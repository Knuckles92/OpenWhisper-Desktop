//! The entry reader opened from History: Cleaned and Original text, Find, zoom, reading time,
//! saving to disk, notes, and links to other records.

use crate::icons;
use crate::state::AppState;
use crate::theme::{Theme, font, mono};
use crate::widgets::{
    audio_player_bar, badge, danger_button, fmt_duration_ms, modal_shell, pill_button, ref_chip,
    scroll_area, search_field, section_label, single_line_input,
};
use ow_app::controller::UiHistoryEntry;
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

#[must_use]
pub fn viewer_modal(s: &AppState, t: &Theme, entry: &UiHistoryEntry, [w, h]: [f32; 2]) -> El {
    let id = entry.id.clone();
    let copy_key = format!("viewer-copy-{id}");
    let copied = s.copied_key.as_ref().is_some_and(|(k, _)| k == &copy_key);
    let restyled = s
        .quick_extra
        .restyled_preview
        .as_ref()
        .filter(|(eid, _, _)| eid == &entry.id);
    let shown_text = if s.viewing_raw_tab && !entry.raw_text.is_empty() {
        entry.raw_text.clone()
    } else if let Some((_, _, txt)) = restyled {
        txt.clone()
    } else {
        entry.text.clone()
    };
    let copy_payload = shown_text.clone();
    let save_id = entry.id.clone();
    let local = entry.origin_device_id.is_none();
    let can_edit = local && matches!(s.viewer_notes_status, Some(Ok(())));
    let retry_id = entry.id.clone();
    let retry_scope = entry.origin_device_id.clone();
    let failed = entry.source == "failed_recording";
    let has_audio = entry.audio_path.is_some();
    let optional_audio = has_audio && entry.origin_device_id.is_none();
    let del_id = entry.id.clone();
    let audio_path = entry.audio_path.clone();
    let zoom_pct = s.viewer_zoom_pct.clamp(85, 175);
    let body_font_sz = 14.5 * (f32::from(zoom_pct) / 100.0);
    let read_mins = ((entry.word_count.max(1) as f64) / 210.0).ceil().max(1.0) as i64;
    let find_q = s.viewer_find_query.text.trim().to_ascii_lowercase();
    let find_hits = if s.viewer_find_open && !find_q.is_empty() {
        shown_text.to_ascii_lowercase().matches(&find_q).count()
    } else {
        0
    };

    let tabs = row()
        .gap(6.0)
        .center_y()
        .child(
            pill_button(
                t,
                "viewer-tab-clean",
                "Cleaned",
                Some(&icons::WAND_SPARKLES),
                !s.viewing_raw_tab,
            )
            .h(28.0)
            .px(9.0)
            .on_press(|s: &mut AppState| s.viewing_raw_tab = false),
        )
        .child(
            pill_button(
                t,
                "viewer-tab-raw",
                "Original Raw",
                Some(&icons::AUDIO_LINES),
                s.viewing_raw_tab,
            )
            .h(28.0)
            .px(9.0)
            .on_press(|s: &mut AppState| s.viewing_raw_tab = true),
        );

    // Document Reader toolbar: Find (Ctrl+F), Zoom (85–175%), Readable/Wide, Save MD/TXT/HTML
    let slug: String = entry
        .title
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(48)
        .collect::<String>()
        .trim_matches('_')
        .to_string();
    let doc_stem = if slug.is_empty() {
        format!("transcript_{}", entry.id)
    } else {
        slug
    };
    let md_title = entry.title.clone();
    let md_body = shown_text.clone();
    let txt_body = shown_text.clone();
    let html_title = entry.title.clone();
    let html_body = shown_text.clone();
    let stem_md = doc_stem.clone();
    let stem_txt = doc_stem.clone();
    let stem_html = doc_stem;

    let reader_toolbar = row()
        .key("viewer-reader-toolbar")
        .w_full().flex_wrap()
        .center_y()
        .justify_between()
        .gap(8.0)
        .flex_wrap()
        .child(
            row()
                .gap(5.0)
                .center_y()
                .child(
                    pill_button(
                        t,
                        "viewer-find-toggle",
                        "Find",
                        Some(&icons::SEARCH),
                        s.viewer_find_open,
                    )
                    .h(26.0)
                    .px(8.0)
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
                        .h(26.0)
                        .px(7.0)
                        .help("Decrease text size")
                        .on_press(|s: &mut AppState| {
                            s.viewer_zoom_pct = s.viewer_zoom_pct.saturating_sub(15).max(85);
                        }),
                )
                .child(badge(format!("{zoom_pct}%"), t.muted, t.field))
                .child(
                    pill_button(t, "viewer-zoom-in", "+", None, false)
                        .h(26.0)
                        .px(7.0)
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
                    .h(26.0)
                    .px(8.0)
                    .on_press(|s: &mut AppState| s.viewer_wide = !s.viewer_wide),
                )
                .child(badge(format!("~{read_mins} min read"), t.faint, t.surface)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(
                    pill_button(t, "viewer-save-md", "Save MD", Some(&icons::DOWNLOAD), false)
                        .h(26.0)
                        .px(8.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let content = format!("# {md_title}\n\n{md_body}\n");
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(stem_md.clone(), "md".into(), content);
                            } else {
                                tx.copy(content);
                                s.toast("Copied Markdown (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "viewer-save-txt", "TXT", None, false)
                        .h(26.0)
                        .px(7.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(
                                    stem_txt.clone(),
                                    "txt".into(),
                                    txt_body.clone(),
                                );
                            } else {
                                tx.copy(txt_body.clone());
                                s.toast("Copied TXT (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                )
                .child(
                    pill_button(t, "viewer-save-html", "HTML", None, false)
                        .h(26.0)
                        .px(7.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let esc = html_body
                                .replace('&', "&amp;")
                                .replace('<', "&lt;")
                                .replace('>', "&gt;");
                            let html = format!(
                                "<!doctype html><html><head><meta charset=\"utf-8\"><title>{html_title}</title></head><body style=\"max-width:720px;margin:2rem auto;font-family:system-ui,sans-serif;line-height:1.6\"><h1>{html_title}</h1><p>{}</p></body></html>",
                                esc.replace('\n', "<br>")
                            );
                            if let Some(b) = s.backend.clone() {
                                b.save_single_document_to_disk(stem_html.clone(), "html".into(), html);
                            } else {
                                tx.copy(html);
                                s.toast("Copied HTML (demo mode)", crate::state::ToastTone::Info, tx);
                            }
                        }),
                ),
        );

    let mut content = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .child(tabs)
                .child({
                    let mut meta = row().gap(6.0).center_y();
                    if let Some(r) = &entry.reference {
                        meta = meta.child(ref_chip(s, t, "viewer", r));
                    }
                    meta.child(badge(
                        format!("{} words", entry.word_count),
                        t.muted,
                        t.surface,
                    ))
                    .child(badge(
                        fmt_duration_ms(entry.duration_ms),
                        t.muted,
                        t.surface,
                    ))
                    .child(badge(
                        entry.model_id.clone(),
                        t.accent_soft,
                        t.tint,
                    ))
                }),
        )
        .child(reader_toolbar);

    if s.viewer_find_open {
        content = content.child(
            row()
                .key("viewer-find-bar")
                .w_full()
                .gap(8.0)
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
                .child(badge(
                    if find_q.is_empty() {
                        "Type to search".to_string()
                    } else if find_hits == 1 {
                        "1 match".to_string()
                    } else {
                        format!("{find_hits} matches")
                    },
                    if find_hits > 0 { t.green_text } else { t.muted },
                    if find_hits > 0 { t.green_wash } else { t.field },
                )),
        );
    }

    let text_box = el()
        .w_full()
        .max_w(if s.viewer_wide { 1200.0 } else { 620.0 })
        .min_h(160.0)
        .padding(16.0)
        .radius(12.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            text(shown_text)
                .font(font(body_font_sz, 430.0).lh(body_font_sz * 1.58))
                .color(t.text)
                .wrap()
                .w_full()
                .selectable(true),
        );

    content = content
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Title").font(font(12.0, 550.0)).color(t.muted))
                .child(if local {
                    single_line_input(
                        t,
                        "viewer-title-edit",
                        "Recording title",
                        &s.editing_title,
                        |s| &mut s.editing_title,
                    )
                } else {
                    text(entry.title.clone()).color(t.text).wrap().w_full()
                }),
        )
        .child(row().w_full().justify_center().child(text_box));

    // Hydrated external references from `record_annotation`
    if let Some(ann) = &s.viewer_annotation
        && !ann.external_refs.is_empty()
    {
        let mut refs_row = row()
            .key("viewer-ext-refs")
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .center_y()
            .child(section_label(t, "Linked references"));
        for (idx, ext) in ann.external_refs.iter().enumerate() {
            let label = ext
                .label
                .as_deref()
                .filter(|l| !l.trim().is_empty())
                .unwrap_or(&ext.system)
                .to_string();
            let open_url = ext.url.clone();
            let rid = entry.id.clone();
            refs_row = refs_row.child(
                pill_button(
                    t,
                    format!("viewer-extref-{idx}"),
                    label,
                    Some(&icons::EXTERNAL_LINK),
                    false,
                )
                .h(26.0)
                .px(8.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(url) = open_url.clone()
                        && let Some(b) = s.backend.clone()
                    {
                        b.open_record_reference(
                            ow_db::refs::RecordKind::Transcription,
                            rid.clone(),
                            url,
                        );
                    }
                }),
            );
        }
        content = content.child(refs_row);
    }

    if let Some(det) = &entry.details {
        let mut parts = Vec::new();
        if let Some(ms) = det.transcription_ms {
            parts.push(format!("ASR {ms} ms"));
        }
        if let Some(provider) = &det.cleanup_provider {
            let model = det
                .cleanup_model
                .as_deref()
                .map(|m| format!(" ({m})"))
                .unwrap_or_default();
            parts.push(format!("Cleanup: {provider}{model}"));
        }
        if let Some(lvl) = &det.cleanup_level {
            parts.push(format!("Level: {lvl}"));
        }
        if let Some(bytes) = det.file_size_bytes {
            parts.push(format!("{} KB", (bytes + 512) / 1024));
        }
        if !parts.is_empty() {
            content = content.child(
                text(parts.join(" · "))
                    .key("viewer-recording-info")
                    .w_full()
                    .wrap()
                    .font(mono(11.0, 500.0))
                    .color(t.faint),
            );
        }
    }

    if local && entry.source == "dictation" && !entry.raw_text.trim().is_empty() {
        let mut restyle_strip = row()
            .key("viewer-restyle")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
                text(if s.quick_extra.restyle_busy {
                    "Restyling…"
                } else {
                    "Restyle:"
                })
                .font(font(12.0, 560.0))
                .color(t.muted),
            );
        for p in s.profiles.iter().take(6) {
            let eid = entry.id.clone();
            let pid = p.id.clone();
            let pname = p.name.clone();
            let active = restyled.is_some_and(|(_, rn, _)| rn == &p.name);
            restyle_strip = restyle_strip.child(
                pill_button(
                    t,
                    format!("viewer-restyle-{}", p.id),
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
        content = content.child(restyle_strip);
    }

    if let Some(path) = audio_path {
        content = content.child(audio_player_bar(
            s,
            t,
            "viewer-audio",
            path,
            entry.duration_ms,
            Some(entry.title.clone()),
        ));
    }

    if can_edit {
        content = content.child(
            col()
                .key("viewer-annotations")
                .w_full()
                .gap(6.0)
                .child(
                    text("Notes / Annotations")
                        .font(font(12.0, 550.0))
                        .color(t.muted),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(
                            col()
                                .grow(1.0)
                                .gap(4.0)
                                .child(text("Summary").font(font(11.5, 540.0)).color(t.muted))
                                .child(single_line_input(
                                    t,
                                    "viewer-summary-edit",
                                    "Short summary (optional)…",
                                    &s.editing_summary,
                                    |s| &mut s.editing_summary,
                                )),
                        )
                        .child(
                            col()
                                .grow(1.0)
                                .gap(4.0)
                                .child(
                                    text("Tags (comma separated)")
                                        .font(font(11.5, 540.0))
                                        .color(t.muted),
                                )
                                .child(single_line_input(
                                    t,
                                    "viewer-tags-edit",
                                    "architecture, meeting, idea…",
                                    &s.editing_tags,
                                    |s| &mut s.editing_tags,
                                )),
                        ),
                )
                .child(
                    el().w_full()
                        .min_h(72.0)
                        .padding(10.0)
                        .radius(10.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&s.editing_notes, font(13.0, 420.0).lh(19.0))
                                .key("viewer-notes-edit")
                                .label("Annotations")
                                .w_full()
                                .color(t.text)
                                .placeholder("Add private notes or context…", t.faint)
                                .on_edit(|s: &mut AppState| &mut s.editing_notes),
                        ),
                ),
        );
    } else if local {
        let message = match &s.viewer_notes_status {
            Some(Err(err)) => format!("Couldn’t load notes. {err}"),
            _ => "Loading notes…".to_owned(),
        };
        content = content.child(
            text(message)
                .key("viewer-annotation-status")
                .font(font(12.5, 440.0))
                .color(t.muted)
                .w_full()
                .wrap(),
        );
    }

    content = content.child(
        row()
            .key("viewer-actions")
            .w_full()
            .flex_wrap()
            .gap(8.0)
            .center_y()
            .child(
                pill_button(
                    t,
                    "viewer-copy-btn",
                    if copied { "Copied" } else { "Copy" },
                    Some(if copied { &icons::CHECK } else { &icons::COPY }),
                    true,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.copy_text(copy_key.clone(), copy_payload.clone(), tx);
                }),
            )
            .child(if can_edit {
                pill_button(
                    t,
                    "viewer-save-btn",
                    "Save Title & Notes",
                    Some(&icons::SAVE),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    let title = s.editing_title.text.clone();
                    let summary = s.editing_summary.text.trim().to_string();
                    let notes = s.editing_notes.text.trim().to_string();
                    let tags: Vec<String> = s
                        .editing_tags
                        .text
                        .split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect();
                    if let Some(b) = s.backend.clone() {
                        b.save_history_edits(save_id.clone(), title, summary, notes, tags);
                    }
                })
            } else {
                el()
            })
            .child(if has_audio && s.retry_batch.is_none() {
                pill_button(
                    t,
                    "viewer-retry-btn",
                    if failed { "Retry" } else { "Re-transcribe" },
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(move |s: &mut AppState| {
                    use crate::state::SavedRecordingAction;
                    let action = if failed {
                        SavedRecordingAction::Retry { queued: false }
                    } else {
                        SavedRecordingAction::Transcribe {
                            scope: retry_scope.clone(),
                        }
                    };
                    s.review_saved_recording(retry_id.clone(), action);
                })
            } else {
                el()
            })
            .child(
                danger_button(t, "viewer-del-btn", "Delete", Some(&icons::TRASH)).on_press(
                    move |s: &mut AppState| {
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
                                id: del_id.clone(),
                                delete_audio: optional_audio.then_some(false),
                                failed_only: false,
                            },
                        });
                    },
                ),
            ),
    );

    modal_shell(
        t,
        "transcript-viewer",
        "Document Reader",
        ((w - 48.0).min(860.0), (h - 48.0).min(680.0)),
        |s, _| {
            s.viewing_entry = None;
            s.viewer_find_open = false;
        },
        scroll_area("viewer-scroll", content),
    )
}
