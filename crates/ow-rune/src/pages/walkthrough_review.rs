//! A finished walkthrough as a storyboard: each screenshot beside the words that led to it.

use super::walkthrough::{
    COPY_ON_FINISH, open_zoom_for_shot, review_send_popover, save_current_review,
    writing_status_banner,
};
use crate::bridge_walkthrough::{
    AfterWalkthroughSave, active_version_patch, next_writeup_operation_id,
};
use crate::icons;
use crate::state::{AppState, DropdownMenu, ToastTone};
use crate::state_walkthrough::{
    PromptModalMode, ReviewViewMode, WriteupDisplayMode, active_writeup_version,
    copy_confirmation_message, detail_versions, format_bytes, markdown_preview_text,
    parse_copy_format, split_writeup_rows, style_for_instructions,
};
use crate::theme::{Theme, blend, font};
use crate::widgets::{
    fmt_clock, icon_button, markdown_view, pill_button, ref_chip, segment, switch,
};
use ow_core::WalkthroughCopyFormat;
use ow_walkthrough::desktop::{UiWalkthroughDetail, WalkthroughDocumentAction};
use rune::{
    Color, Cursor, DragItem, El, Phase, ScrollSpec, SurfaceFit, TextEdit, Tx, col, el, icon, row,
    text, text_input,
};

// ---------------------------------------------------------------------------
// What the menus and buttons do with the walkthrough on show
// ---------------------------------------------------------------------------

/// The walkthrough on show, and whether it can be acted on.
pub(crate) struct Shown {
    id: String,
    /// The version on show: 1 is as spoken, and each write-up is one more.
    version: u32,
    pub(crate) written: bool,
    dirty: bool,
    busy: bool,
}

/// A drag must refer to the same version as the visible Open command.
pub(crate) fn refresh_documents(s: &mut AppState) {
    let target = s
        .selected_walkthrough
        .as_ref()
        .filter(|d| matches!(d.status.as_str(), "completed" | "ready"))
        .map(|d| {
            let version = match s.wt_deep.effective_review_mode(d) {
                ReviewViewMode::Spoken => 1,
                ReviewViewMode::Writeup => active_writeup_version(d),
            };
            (d.id.as_str(), version)
        });
    if target
        == s.wt_deep
            .review_doc_key
            .as_ref()
            .map(|(id, v)| (id.as_str(), *v))
    {
        return;
    }
    s.wt_deep.review_pdf_path = None;
    s.wt_deep.review_docx_path = None;
    s.wt_deep.review_md_path = None;
    s.wt_deep.review_doc_key = target.map(|(id, v)| (id.to_owned(), v));
    if let Some((id, version)) = &s.wt_deep.review_doc_key
        && let Some(b) = &s.backend
    {
        b.hydrate_review_documents(id.clone(), *version);
    }
}

pub(crate) fn shown(s: &AppState) -> Option<Shown> {
    let detail = s.selected_walkthrough.as_ref()?;
    let writing = s.walkthrough_writing
        || s.wt_deep
            .writing_job
            .as_ref()
            .is_some_and(|job| job.id == detail.id);
    Some(Shown {
        id: detail.id.clone(),
        version: match s.wt_deep.effective_review_mode(detail) {
            ReviewViewMode::Spoken => 1,
            ReviewViewMode::Writeup => active_writeup_version(detail),
        },
        written: detail_versions(detail).len() > 1,
        dirty: s.wt_deep.is_dirty(detail),
        busy: s.wt_deep.saving || s.wt_deep.copy_busy || s.wt_deep.send_busy || writing,
    })
}

/// Copies the version on show, saving unsaved edits first.
pub(crate) fn copy_as(s: &mut AppState, format: WalkthroughCopyFormat, tx: &mut Tx) {
    let Some(on) = shown(s).filter(|on| !on.busy) else {
        return;
    };
    if on.dirty {
        let version = on.version;
        save_current_review(s, tx, None, AfterWalkthroughSave::Copy { format, version });
    } else if let Some(b) = s.backend.clone() {
        s.wt_deep.copy_busy = true;
        b.copy_walkthrough(on.id, format, Some(on.version));
    } else {
        s.toast(copy_confirmation_message(format), ToastTone::Success, tx);
    }
}

/// Opens one of the version's documents, or shows it in its folder.
pub(crate) fn open_document(s: &mut AppState, action: WalkthroughDocumentAction) {
    let Some(on) = shown(s).filter(|on| !on.busy) else {
        return;
    };
    if let Some(b) = s.backend.clone() {
        b.open_walkthrough_document(on.id, on.version, action, false);
    }
}

/// Saves a copy of the version on show as "pdf", "docx" or "markdown".
pub(crate) fn export_as(s: &mut AppState, format: &str, tx: &mut Tx) {
    let Some(on) = shown(s) else { return };
    if on.dirty || on.busy {
        s.toast("Save changes before exporting.", ToastTone::Warning, tx);
    } else if let Some(b) = s.backend.clone() {
        s.wt_deep.copy_busy = true;
        b.export_walkthrough_version(on.id, format.to_owned(), Some(on.version));
    }
}

/// Writes the walkthrough up again in `style`, or in the style chosen in the column.
pub(crate) fn redo(s: &mut AppState, style: Option<(String, String)>, tx: &mut Tx) {
    let Some(on) = shown(s).filter(|on| !on.busy) else {
        return;
    };
    let (style, custom_prompt) = match style {
        Some((name, instructions)) => (name, Some(instructions)),
        None => (
            style_for_instructions(
                &s.walkthrough_ui.writeup_prompt.text,
                s.wt_deep.effective_styles(),
            )
            .map_or("Walkthrough", |style| style.name.as_str())
            .to_owned(),
            None,
        ),
    };
    if on.dirty {
        let after = AfterWalkthroughSave::RegenerateWriteup {
            style,
            custom_prompt,
        };
        save_current_review(s, tx, None, after);
    } else if let Some(b) = s.backend.clone() {
        let operation = next_writeup_operation_id();
        s.walkthrough_writing = true;
        s.wt_deep.local_writeup_op = Some(operation.clone());
        b.generate_walkthrough_writeup_op(on.id, style, custom_prompt, operation);
    }
}

pub(crate) fn redo_with_prompt(s: &mut AppState) {
    let Some(on) = shown(s) else { return };
    let words = s.walkthrough_ui.writeup_prompt.text.clone();
    s.wt_deep
        .open_prompt_modal(PromptModalMode::Redo, &words, Some(on.id));
}

pub(crate) fn ask_to_delete(s: &mut AppState) {
    s.wt_deep.delete_confirm_id = shown(s).map(|on| on.id);
}

pub(crate) fn toggle_send(s: &mut AppState) {
    s.walkthrough_ui.send_menu_open = !s.walkthrough_ui.send_menu_open;
    s.wt_deep.send_selected_target = None;
    if s.walkthrough_ui.send_menu_open
        && let Some(b) = s.backend.clone()
    {
        s.wt_deep.send_loading_options = true;
        b.open_walkthrough_send_picker();
    }
}

/// Shows write-up `version`.
pub(crate) fn show_version(s: &mut AppState, version: u32) {
    let Some(on) = shown(s).filter(|on| !on.dirty && !on.busy) else {
        return;
    };
    if let Some(b) = s.backend.clone() {
        let patch = active_version_patch(version);
        b.update_walkthrough(on.id, patch, None, AfterWalkthroughSave::None);
    } else if let Some(detail) = &mut s.selected_walkthrough {
        detail.active_writeup_version = Some(version);
        let detail = detail.clone();
        s.wt_deep.sync_from_detail(&detail, false);
    }
}

fn show_mode(s: &mut AppState, mode: ReviewViewMode) {
    let Some(on) = shown(s).filter(|on| !on.dirty && !on.busy) else {
        return;
    };
    let Some(detail) = s.selected_walkthrough.clone() else {
        return;
    };
    s.wt_deep.ensure_synced(&detail);
    s.wt_deep.review_mode = mode;
    s.wt_deep.last_export = None;
    let version = active_writeup_version(&detail);
    if mode == ReviewViewMode::Writeup
        && version > 1
        && let Some(b) = s.backend.clone()
    {
        b.get_walkthrough_writeup_screenshots(on.id, version);
    }
}

/// Closes the storyboard. The walkthrough stays in the side panel and the library.
fn close(s: &mut AppState) {
    if shown(s).is_some_and(|on| on.dirty || on.busy) {
        return;
    }
    s.selected_walkthrough = None;
    s.wt_deep.library_selected_id = None;
    s.walkthrough_ui.send_menu_open = false;
    if let Some(b) = s.backend.clone() {
        b.refresh_walkthroughs();
    }
}

/// Runs an edit on the draft of the walkthrough on show.
fn edit_draft(s: &mut AppState, edit: impl FnOnce(&mut AppState)) {
    if shown(s).is_none_or(|on| on.busy) {
        return;
    }
    if let Some(detail) = s.selected_walkthrough.clone() {
        s.wt_deep.ensure_synced(&detail);
        edit(s);
    }
}

// ---------------------------------------------------------------------------
// The storyboard
// ---------------------------------------------------------------------------

pub(super) fn view(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    in_library: bool,
    width: f32,
) -> El {
    let Some(on) = shown(s) else { return el() };
    let mode = s.wt_deep.effective_review_mode(detail);
    let mut head = col()
        .key("wt-rev-header")
        .w_full()
        .gap(9.0)
        .pt(5.0)
        .child(header(s, t, detail, &on, in_library, width));
    if on.written {
        head = head.child(version_row(s, t, detail, mode, in_library));
    }
    if s.walkthrough_ui.send_menu_open {
        head = head.child(review_send_popover(
            s, t, &on.id, on.version, on.dirty, on.busy,
        ));
    }
    if let Some(job) = &s.wt_deep.writing_job
        && job.id == detail.id
    {
        head = head.child(writing_status_banner(s, t, job));
    } else if s.walkthrough_writing {
        let job = ow_walkthrough::write_up::WalkthroughWriting {
            id: detail.id.clone(),
            operation: s.wt_deep.local_writeup_op.clone().unwrap_or_default(),
            automatic: false,
            stopping: false,
            section: None,
        };
        head = head.child(writing_status_banner(s, t, &job));
    }
    if let Some(export) = last_export(s, t) {
        head = head.child(export);
    }

    let rows = match mode {
        ReviewViewMode::Spoken => spoken_rows(s, t, detail, width),
        ReviewViewMode::Writeup => writeup_rows(s, t, detail, on.version, width),
    };
    let root = col()
        .key(if in_library {
            "wt-lib-review-panel"
        } else {
            "wt-storyboard-panel"
        })
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(10.0)
        .child(head)
        .child(
            col()
                .key(if in_library {
                    "wt-lib-review-scroll"
                } else {
                    "wt-storyboard-scroll"
                })
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(rows),
        );
    let root = if on.dirty {
        root.child(save_bar(s, t, mode, on.written))
    } else {
        root
    };
    if in_library { root.padding(16.0) } else { root }
}

/// A round-ended button of the header row.
fn header_button(t: &Theme, key: &'static str, label: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .h(30.0)
        .center()
        .fill(t.surface)
        .border(1.0, t.border)
        .radius(14.0)
        .hover_fill(t.hover)
        .focus_ring(1.5, 1.0, t.focus_ring_color())
}

fn header(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    on: &Shown,
    in_library: bool,
    width: f32,
) -> El {
    let count = if s.wt_deep.is_synced_with(detail) {
        s.wt_deep
            .draft_shots
            .iter()
            .filter(|row| row.shot.included)
            .count()
    } else {
        detail.shots.iter().filter(|shot| shot.included).count()
    };
    let mut meta = row().gap(8.0).center_y().child(
        text(format!(
            "{count} screenshot{} · {}",
            if count == 1 { "" } else { "s" },
            fmt_clock(detail.duration_sec)
        ))
        .font(font(13.0, 420.0).lh(17.0))
        .color(t.muted),
    );
    if let Some(reference) = &detail.reference {
        meta = meta.child(ref_chip(s, t, "wt-rev", reference));
    }
    let title = if detail.title.trim().is_empty() {
        "Walkthrough"
    } else {
        detail.title.trim()
    };

    let (copy_key, caret_key, open_key, more_key) = if in_library {
        (
            "wt-lib-copy",
            "wt-lib-copy-caret",
            "wt-lib-open",
            "wt-lib-more",
        )
    } else {
        (
            "wt-copy-primary",
            "wt-copy-caret",
            "wt-open-pdf-btn",
            "wt-more-toggle",
        )
    };
    let format = parse_copy_format(&s.settings.walkthrough_default_export);
    let name = COPY_ON_FINISH
        .iter()
        .find(|(each, _, _)| *each == format)
        .map_or("PDF", |(_, _, label)| *label);
    let copy_label = match (on.dirty, format == WalkthroughCopyFormat::AgentTask) {
        (false, false) => format!("Copy {name}"),
        (false, true) => "Copy for agent".to_owned(),
        (true, false) => format!("Save & copy {name}"),
        (true, true) => "Save & copy for agent".to_owned(),
    };
    let half = |key: &'static str, label: &str| {
        el().key(key)
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .h(30.0)
            .center()
            .fill(t.accent)
            .hover_brightness(1.08)
            .press_brightness(0.92)
            .focus_ring(1.5, 1.0, t.focus_ring_color())
    };
    let copy = row()
        .opacity(if on.busy { 0.5 } else { 1.0 })
        .child(
            half(copy_key, &copy_label)
                .pl(15.0)
                .pr(12.0)
                .corners([14.0, 0.0, 0.0, 14.0])
                .child(
                    text(copy_label.clone())
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(Color::WHITE)
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| copy_as(s, format, tx)),
        )
        .child(
            el().w(1.0)
                .h(30.0)
                .fill(blend(t.accent, Color::WHITE, 0.25)),
        )
        .child(
            half(caret_key, "Copy as")
                .w(30.0)
                .corners([0.0, 14.0, 14.0, 0.0])
                .child(
                    icon(&icons::CHEVRON_DOWN, 13.0)
                        .color(Color::WHITE)
                        .a11y_hidden(),
                )
                .on_press(move |s: &mut AppState| {
                    s.open_menu(DropdownMenu::ReviewCopy, caret_key);
                }),
        );

    let mut actions = row()
        .flex_wrap()
        .max_w(width.max(0.0))
        .gap(8.0)
        .center_y()
        .child(copy);
    if width >= 760.0 {
        actions = actions.child(
            header_button(t, "wt-send-btn", "Send to an agent")
                .px(14.0)
                .gap(8.0)
                .child(
                    text("Send to")
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(t.text)
                        .a11y_hidden(),
                )
                .child(icon(&icons::CHEVRON_DOWN, 13.0).color(t.muted))
                .on_press(toggle_send),
        );
    }
    let mut open = header_button(t, open_key, "Open PDF")
        .gap(8.0)
        .child(
            icon(&icons::EXTERNAL_LINK, 16.0)
                .color(t.muted)
                .a11y_hidden(),
        )
        // The PDF can be dragged straight into another app.
        .drag_out(|s: &AppState| {
            s.wt_deep
                .review_pdf_path
                .as_ref()
                .map(|path| DragItem::new().file(path))
        })
        .on_press(|s: &mut AppState| open_document(s, WalkthroughDocumentAction::OpenPdf));
    open = if width >= 860.0 {
        open.px(14.0).child(
            text("Open PDF")
                .font(font(13.0, 600.0).lh(17.0))
                .color(t.text)
                .a11y_hidden(),
        )
    } else {
        open.w(50.0)
    };
    actions = actions.child(open).child(
        icon_button(t, more_key, "More", &icons::DOTS, t.muted, 32.0)
            .on_press(move |s: &mut AppState| s.open_menu(DropdownMenu::ReviewMore, more_key)),
    );
    if !in_library {
        actions = actions.child(
            icon_button(
                t,
                "wt-rev-close",
                "Close walkthrough",
                &icons::X,
                t.muted,
                32.0,
            )
            .help("Close. It stays under Walkthroughs in the side panel.")
            .on_press(close),
        );
    }

    row()
        .key("wt-rev-head-top")
        .w_full()
        .flex_wrap()
        .gap(10.0)
        .justify_between()
        .child(
            col()
                .grow(1.0)
                .flex_basis(240.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(title.to_owned())
                        .font(font(20.0, 700.0).lh(24.0))
                        .color(t.text)
                        .wrap()
                        .max_lines(2)
                        .w_full(),
                )
                .child(meta),
        )
        .child(actions)
}

/// AI write-up or as spoken, which write-up, and how it is shown.
fn version_row(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    mode: ReviewViewMode,
    in_library: bool,
) -> El {
    let written = mode == ReviewViewMode::Writeup;
    let mut line = row()
        .key("wt-version-row")
        .flex_wrap()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .role("radiogroup")
                .label("Which version of the walkthrough shows")
                .w(248.0)
                .padding(2.0)
                .radius(8.0)
                .border(1.0, t.border)
                .child(
                    segment(t, "wt-mode-writeup", "AI write-up", written)
                        .on_press(|s: &mut AppState| show_mode(s, ReviewViewMode::Writeup)),
                )
                .child(
                    segment(t, "wt-mode-spoken", "As spoken", !written)
                        .on_press(|s: &mut AppState| show_mode(s, ReviewViewMode::Spoken)),
                ),
        );
    if !written {
        return line;
    }
    let versions = detail_versions(detail);
    if versions.len() > 2 {
        let version = active_writeup_version(detail);
        let place = versions
            .iter()
            .position(|each| each.version == version)
            .unwrap_or(1)
            .max(1);
        let key = if in_library {
            "wt-lib-version-picker"
        } else {
            "wt-version-picker"
        };
        let label = format!("Version {place} of {}", versions.len() - 1);
        line = line.child(
            row()
                .key(key)
                .role("button")
                .label(label.clone())
                .help("Each time it's written up again, the one before is kept here")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(20.0)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(8.0)
                .fill(t.tint)
                .focus_ring(1.5, 1.0, t.focus_ring_color())
                .child(
                    text(label)
                        .font(font(11.0, 600.0).lh(15.0))
                        .color(t.accent_soft)
                        .a11y_hidden(),
                )
                .child(icon(&icons::CHEVRON_DOWN, 10.0).color(t.accent_soft))
                .on_press(move |s: &mut AppState| {
                    s.open_menu(DropdownMenu::ReviewVersion, key);
                }),
        );
    }
    let showing = writeup_display(s);
    let mut views = row()
        .role("radiogroup")
        .label("How the write-up is shown")
        .w(240.0)
        .padding(2.0)
        .radius(8.0)
        .border(1.0, t.border);
    for (display, key, label) in [
        (
            WriteupDisplayMode::Storyboard,
            "wt-wu-mode-storyboard",
            "Edit",
        ),
        (WriteupDisplayMode::Preview, "wt-wu-mode-preview", "Preview"),
        (WriteupDisplayMode::Raw, "wt-wu-mode-raw", "Markdown"),
    ] {
        views = views.child(segment(t, key, label, showing == display).on_press(
            move |s: &mut AppState| {
                edit_draft(s, |s| s.wt_deep.set_writeup_view_mode(display));
            },
        ));
    }
    line.child(el().grow(1.0)).child(views)
}

fn writeup_display(s: &AppState) -> WriteupDisplayMode {
    if s.wt_deep.writeup_raw_mode {
        WriteupDisplayMode::Raw
    } else {
        s.wt_deep.writeup_view_mode
    }
}

/// Where the last export went.
fn last_export(s: &AppState, t: &Theme) -> Option<El> {
    let export = s.wt_deep.last_export.as_ref()?;
    let path = export.output_path.clone();
    Some(
        row()
            .key("wt-last-export")
            .flex_wrap()
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .radius(10.0)
            .fill(t.green_wash)
            .child(
                text(format!(
                    "Saved {} ({})",
                    export.file_name,
                    format_bytes(export.bytes_written)
                ))
                .help(export.output_path.clone())
                .font(font(12.0, 500.0))
                .color(t.green_text)
                .truncate()
                .min_w(140.0)
                .grow(1.0),
            )
            .child(
                pill_button(t, "wt-exp-copy-path", "Copy path", None, false).on_press(
                    move |s: &mut AppState, tx: &mut Tx| {
                        s.copy_text("wt-exp-path", path.clone(), tx);
                    },
                ),
            )
            .child(
                pill_button(t, "wt-exp-reveal", "Show in folder", None, false).on_press(
                    |s: &mut AppState| {
                        open_document(s, WalkthroughDocumentAction::Reveal);
                    },
                ),
            )
            .child(
                icon_button(t, "wt-exp-dismiss", "Dismiss", &icons::X, t.muted, 24.0)
                    .on_press(|s: &mut AppState| s.wt_deep.last_export = None),
            ),
    )
}

/// Unsaved edits, and what to do with them.
fn save_bar(s: &AppState, t: &Theme, mode: ReviewViewMode, written: bool) -> El {
    let redo_too = mode == ReviewViewMode::Spoken && (written || s.settings.walkthrough_ai_writeup);
    let mut bar = row()
        .key("wt-dirty-bar")
        .w_full()
        .flex_wrap()
        .pl(16.0)
        .pr(8.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .radius(16.0)
        .fill(t.surface)
        .border(1.0, t.accent.alpha(0.35))
        .child(
            text("Unsaved changes")
                .font(font(13.0, 420.0).lh(18.0))
                .color(t.text)
                .grow(1.0),
        )
        .child(
            pill_button(t, "wt-dirty-discard", "Discard", None, false)
                .border(1.0, Color::TRANSPARENT)
                .on_press(|s: &mut AppState| {
                    if let Some(detail) = s.selected_walkthrough.clone() {
                        s.wt_deep.discard_draft(&detail);
                    }
                }),
        )
        .child(
            pill_button(
                t,
                "wt-dirty-save",
                if s.wt_deep.saving {
                    "Saving…"
                } else {
                    "Save changes"
                },
                None,
                true,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                if !s.wt_deep.saving {
                    let done = Some("Saved storyboard changes");
                    save_current_review(s, tx, done, AfterWalkthroughSave::None);
                }
            }),
        );
    if redo_too {
        bar = bar.child(
            pill_button(
                t,
                "wt-dirty-save-redo",
                if written {
                    "Save and redo write-up"
                } else {
                    "Save and write up"
                },
                None,
                true,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| redo(s, None, tx)),
        );
    }
    bar
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// One screenshot beside its words.
struct Section<'a> {
    /// The row's key, which stays with it when it moves.
    key: String,
    /// Where it is among the rows that can move. None for the words after the last screenshot.
    place: Option<usize>,
    number: usize,
    stamp: String,
    /// The switch that leaves the screenshot out, if this version has one.
    include: Option<El>,
    picture: El,
    notes: &'a [String],
    editor: El,
}

type Move = fn(&mut AppState, usize, isize);

fn section_row(t: &Theme, section: Section, count: usize, width: f32, move_row: Move) -> El {
    let Section {
        key,
        place,
        number,
        stamp,
        include,
        picture,
        notes,
        editor,
    } = section;
    let mut lead = row().w_full().h(24.0).gap(8.0).center_y().child(
        el().size(22.0, 22.0)
            .center()
            .radius(11.0)
            .fill(t.accent)
            .child(
                text(number.to_string())
                    .font(font(11.0, 700.0).lh(15.0))
                    .color(Color::WHITE),
            ),
    );
    if !stamp.is_empty() {
        lead = lead.child(
            text(stamp)
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.muted)
                .truncate(),
        );
    }
    if let Some(switch) = include {
        lead = lead
            .child(el().grow(1.0))
            .child(
                text("Include screenshot")
                    .font(font(12.0, 420.0).lh(16.0))
                    .color(t.muted),
            )
            .child(switch);
    }
    let words = notes.iter().enumerate().fold(
        col().min_w(0.0).gap(8.0).child(lead).child(editor),
        |words, (at, note)| words.child(note_box(t, format!("{key}-note-{at}"), note)),
    );
    let picture_width = picture_width(width);
    let narrow = width < 480.0;
    let content = if narrow {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(10.0)
            .child(picture)
            .child(words.w_full())
    } else {
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(10.0)
            .child(el().w(picture_width).child(picture))
            .child(words.grow(1.0))
    };
    row()
        .key(key.clone())
        .w_full()
        .pl(8.0)
        .pr(14.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .radius(14.0)
        .fill(t.surface)
        .border(1.0, t.border_subtle())
        .child(grip(t, &key, place, count, move_row))
        .child(content)
}

/// The dots a row is dragged by. Up and Down move it from the keyboard.
fn grip(t: &Theme, key: &str, place: Option<usize>, count: usize, move_row: Move) -> El {
    let Some(place) = place else {
        return el().w(14.0);
    };
    /// About one row's height: how far a drag must go to pass a neighbour.
    const ROW_PITCH: f32 = 170.0;
    el().key(format!("{key}-grip"))
        .role("button")
        .label(format!("Move section {}", place + 1))
        .help("Drag to move. Up and Down move it too.")
        .focusable(true)
        .cursor(Cursor::Grab)
        .w(14.0)
        .h(48.0)
        .center()
        .radius(4.0)
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .child(icon(&icons::GRIP, 16.0).color(t.faint).a11y_hidden())
        .on_key(move |s: &mut AppState, event: &rune::KeyEvent, _| {
            let step = match event.key {
                rune::Key::Up if place > 0 => -1,
                rune::Key::Down if place + 1 < count => 1,
                _ => return false,
            };
            edit_draft(s, |s| move_row(s, place, step));
            true
        })
        .on_drag(move |s: &mut AppState, drag: &mut rune::Drag, _| {
            if drag.phase != Phase::Up || drag.escaped {
                return;
            }
            let last = count.saturating_sub(1) as isize;
            let steps = (drag.dy / ROW_PITCH).round() as isize;
            let target = (place as isize + steps).clamp(0, last);
            let step = target - place as isize;
            if step != 0 {
                edit_draft(s, |s| move_row(s, place, step));
            }
        })
}

fn note_box(t: &Theme, key: String, note: &str) -> El {
    text(format!("Note for the agent · not in the document\n{note}"))
        .key(key)
        .font(font(12.0, 420.0).lh(16.0))
        .color(t.purple_text)
        .wrap()
        .w_full()
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(t.purple.alpha(0.1))
        .border(1.0, t.purple.alpha(0.28))
}

/// Screenshots take three parts of a row and words four, up to 360 points wide.
fn picture_width(width: f32) -> f32 {
    if width < 480.0 {
        (width - 50.0).max(120.0)
    } else {
        ((width - 58.0) * 3.0 / 7.0).min(360.0)
    }
}

/// The words of a section, which can be edited in place.
fn words_box(t: &Theme, input: El) -> El {
    el().w_full()
        .px(9.0)
        .py(8.0)
        .radius(10.0)
        .fill(blend(t.surface, t.text, 0.035))
        .border(1.0, Color::TRANSPARENT)
        .hover_border(blend(t.surface, t.text, 0.08))
        .child(input.w_full().color(t.text))
}

fn words_font() -> rune::TextStyle {
    font(14.0, 420.0).lh(18.0)
}

/// Where a section's screenshot comes from.
struct Picture<'a> {
    key: String,
    /// The image's key in the media cache.
    media: Option<String>,
    walkthrough: &'a str,
    version: u32,
    shot: String,
    title: String,
    /// The screenshot can be drawn on. Write-ups keep theirs as they were written.
    markup: bool,
    included: bool,
}

fn picture(s: &AppState, t: &Theme, width: f32, of: Picture) -> El {
    let w = picture_width(width);
    let image = of.media.as_deref().and_then(|key| s.media.get(key));
    let h = image.map_or(64.0, |image| {
        (w * image.height as f32 / image.width.max(1) as f32).min(225.0)
    });
    let pixels = of.media.as_deref().and_then(|key| s.media.pixels(key));
    let frame = el()
        .key(format!("{}-image", of.key))
        .role("button")
        .label(format!("Open {} at full size", of.title))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(h)
        .radius(8.0)
        .focus_ring(1.5, 1.0, t.focus_ring_color())
        .opacity(if of.included { 1.0 } else { 0.35 });
    let (wid, version, shot, title) = (
        of.walkthrough.to_owned(),
        of.version,
        of.shot.clone(),
        of.title.clone(),
    );
    let frame = match pixels {
        Some(pixels) => frame.pixels_fit(pixels, SurfaceFit::Fit),
        None => frame
            .center()
            .border(1.0, t.border)
            .border_dash(4.0, 3.0)
            .child(
                text("Loading screenshot…")
                    .font(font(12.0, 420.0))
                    .color(t.faint),
            ),
    }
    .on_press(move |s: &mut AppState| {
        open_zoom_for_shot(s, wid.clone(), version, shot.clone(), title.clone());
    });

    let corner = |key: String, label: &'static str, mark: &'static rune::Icon| {
        icon_button(t, key, label, mark, Color::WHITE, 26.0)
            .fill(Color::srgb(0x1c1c1e).alpha(0.82))
            .hover_fill(Color::srgb(0x3a3a3c))
    };
    let (wid, shot) = (of.walkthrough.to_owned(), of.shot.clone());
    let mut corners = row().pin(None, Some(7.0), Some(7.0), None).gap(4.0);
    if of.markup {
        let (wid, shot) = (wid.clone(), shot.clone());
        corners = corners.child(
            corner(format!("{}-markup", of.key), "Mark up", &icons::EDIT).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    crate::bridge_walkthrough::annotate_shot(s, tx, &wid, &shot);
                },
            ),
        );
    }
    corners = corners.child(
        corner(format!("{}-copy", of.key), "Copy screenshot", &icons::COPY).on_press(
            move |s: &mut AppState, tx: &mut Tx| {
                if let Some(b) = s.backend.clone() {
                    b.copy_walkthrough_screenshot(wid.clone(), version, shot.clone());
                } else {
                    s.toast("Screenshot copied.", ToastTone::Success, tx);
                }
            },
        ),
    );
    el().w_full().child(frame).child(corners)
}

fn no_picture(t: &Theme, words: &str) -> El {
    el().w_full()
        .h(64.0)
        .center()
        .radius(8.0)
        .border(1.0, blend(t.surface, t.text, 0.14))
        .border_dash(3.0, 2.0)
        .child(
            text(words.to_owned())
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.faint),
        )
}

fn row_list(key: &'static str) -> El {
    col().key(key).w_full().gap(12.0).pb(12.0)
}

fn spoken_rows(s: &AppState, t: &Theme, detail: &UiWalkthroughDetail, width: f32) -> El {
    let synced = s.wt_deep.is_synced_with(detail);
    let count = if synced {
        s.wt_deep.draft_shots.len()
    } else {
        detail.shots.len()
    };
    let move_row: Move = |s, place, step| s.wt_deep.move_draft_shot(place, step);
    let mut list = row_list("wt-spoken-body");
    for place in 0..count {
        let saved;
        let (shot, narration) = if synced {
            let row = &s.wt_deep.draft_shots[place];
            (&row.shot, &row.narration)
        } else {
            saved = TextEdit::new(&detail.shots[place].narration);
            (&detail.shots[place], &saved)
        };
        let id = shot.id.clone();
        let toggle_id = id.clone();
        let input = text_input(narration, words_font())
            .key(format!("sp-narration-{id}"))
            .label(format!("Section {} transcript", place + 1))
            .placeholder("Nothing was said here", t.faint)
            .on_edit(move |s: &mut AppState| {
                if let Some(detail) = s.selected_walkthrough.clone() {
                    s.wt_deep.ensure_synced(&detail);
                }
                s.wt_deep.shot_narration_mut(&id)
            });
        let section = Section {
            key: format!("wt-shot-card-{}", shot.id),
            place: Some(place),
            number: place + 1,
            stamp: format!("Screenshot at {}", fmt_clock(shot.timestamp_sec as u64)),
            include: Some(switch(
                t,
                format!("sp-inc-{}", shot.id),
                format!("Include screenshot {}", place + 1),
                shot.included,
                move |s, _| {
                    let id = toggle_id.clone();
                    edit_draft(s, |s| s.wt_deep.toggle_draft_shot(&id));
                },
            )),
            picture: picture(
                s,
                t,
                width,
                Picture {
                    key: format!("sp-shot-{}", shot.id),
                    media: Some(shot.id.clone()),
                    walkthrough: &detail.id,
                    version: 1,
                    shot: shot.id.clone(),
                    title: format!("Screenshot {}", place + 1),
                    markup: true,
                    included: shot.included,
                },
            ),
            notes: &shot.agent_notes,
            editor: words_box(t, input),
        };
        list = list.child(section_row(t, section, count, width, move_row));
    }

    let saved_tail = TextEdit::new(&detail.trailing_narration);
    let tail = if synced {
        &s.wt_deep.draft_tail
    } else {
        &saved_tail
    };
    let input = text_input(tail, words_font())
        .key("wt-tail-narration-input")
        .label("Words after the last screenshot")
        .placeholder("Add words after the last screenshot…", t.faint)
        .on_edit(|s: &mut AppState| {
            if let Some(detail) = s.selected_walkthrough.clone() {
                s.wt_deep.ensure_synced(&detail);
            }
            &mut s.wt_deep.draft_tail
        });
    let section = Section {
        key: "wt-trailing-narration-card".to_owned(),
        place: None,
        number: count + 1,
        stamp: String::new(),
        include: None,
        picture: no_picture(t, "No screenshot"),
        notes: &detail.trailing_agent_notes,
        editor: words_box(t, input),
    };
    list.child(section_row(t, section, count, width, move_row))
}

fn writeup_rows(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    version: u32,
    width: f32,
) -> El {
    let versions = detail_versions(detail);
    let Some(current) = versions.iter().find(|each| each.version == version) else {
        return row_list("wt-writeup-body");
    };
    let synced =
        s.wt_deep.is_synced_with(detail) && s.wt_deep.synced_writeup_version == Some(version);
    let mut list = row_list("wt-writeup-body");
    if let Some(error) = &s.wt_deep.writeup_screenshots_error {
        list = list.child(
            text(format!("Couldn't load screenshots: {error}"))
                .font(font(12.0, 420.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let display = writeup_display(s);
    if display == WriteupDisplayMode::Raw {
        let saved = TextEdit::new(&current.markdown);
        let source = if synced {
            &s.wt_deep.draft_writeup_raw
        } else {
            &saved
        };
        return list.child(words_box(
            t,
            text_input(source, words_font())
                .key(format!("wt-wu-raw-{version}"))
                .label("Write-up Markdown")
                .placeholder("Write-up Markdown…", t.faint)
                .on_edit(|s: &mut AppState| {
                    if let Some(detail) = s.selected_walkthrough.clone() {
                        s.wt_deep.ensure_synced(&detail);
                    }
                    &mut s.wt_deep.draft_writeup_raw
                }),
        ));
    }

    let saved_rows;
    let rows = if synced {
        s.wt_deep.draft_writeup_rows.as_slice()
    } else {
        saved_rows = split_writeup_rows(&current.markdown, &mut 900_000);
        saved_rows.as_slice()
    };
    let shots = s
        .wt_deep
        .writeup_screenshots
        .get(&(detail.id.clone(), version));
    let move_row: Move = |s, place, step| s.wt_deep.move_writeup_row(place, step);
    let preview = display == WriteupDisplayMode::Preview;
    let mut page = col().w_full().padding(18.0).gap(12.0);
    for (place, part) in rows.iter().enumerate() {
        let key = part.key;
        // The file name in the write-up's image line, without its extension.
        let stem = part
            .target
            .as_deref()
            .map(|name| name.strip_suffix(".png").unwrap_or(name));
        let image = stem.map(|stem| {
            let found = shots.and_then(|list| list.iter().find(|shot| shot.id == stem));
            let written = format!("wu:{}:{version}:{stem}", detail.id);
            let media = if s.media.contains(&written) {
                Some(written)
            } else {
                found
                    .and_then(|shot| shot.shot_id.clone())
                    .or_else(|| {
                        let file = format!("{stem}.png");
                        detail
                            .shots
                            .iter()
                            .find(|shot| {
                                shot.id == stem
                                    || shot
                                        .image_path
                                        .as_deref()
                                        .is_some_and(|path| path.ends_with(&file))
                            })
                            .map(|shot| shot.id.clone())
                    })
                    .filter(|key| s.media.contains(key))
            };
            Picture {
                key: format!("wu-shot-{key}"),
                media,
                walkthrough: &detail.id,
                version,
                shot: stem.to_owned(),
                title: format!("screenshot {}", place + 1),
                markup: false,
                included: true,
            }
        });
        if preview {
            let words = markdown_preview_text(&part.words.text);
            if !words.trim().is_empty() {
                page = page.child(markdown_view(t, format!("wu-prev-md-{key}"), &words));
            }
            if let Some(image) = image {
                page = page.child(
                    el().w(picture_width(width))
                        .child(picture(s, t, width, image)),
                );
            }
            continue;
        }
        let input = text_input(&part.words, words_font())
            .key(format!("wu-text-{key}"))
            .label(format!("Section {} Markdown", place + 1))
            .placeholder("Add words for this section…", t.faint)
            .on_edit(move |s: &mut AppState| {
                if let Some(detail) = s.selected_walkthrough.clone() {
                    s.wt_deep.ensure_synced(&detail);
                }
                s.wt_deep.writeup_row_mut(key)
            });
        let section = Section {
            key: format!("wu-row-{key}"),
            place: Some(place),
            number: place + 1,
            stamp: String::new(),
            include: None,
            picture: match image {
                Some(image) => picture(s, t, width, image),
                None => no_picture(t, "No screenshot"),
            },
            notes: &[],
            editor: words_box(t, input),
        };
        list = list.child(section_row(t, section, rows.len(), width, move_row));
    }
    if preview {
        list = list.child(page.radius(14.0).fill(t.surface));
    }
    list
}
