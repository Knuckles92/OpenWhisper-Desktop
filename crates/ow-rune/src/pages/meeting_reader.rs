//! What the head of a finished meeting offers: its title, and everything it can be turned into.

use crate::icons;
use crate::pages::meeting_setup::{build_reader_html, build_reader_markdown, build_reader_txt};
use crate::state::{AppState, DropdownMenu, ToastTone};
use crate::state_meeting::{MeetingReaderEditorState, ReaderEditorMode};
use crate::theme::{Theme, font};
use crate::widgets::{
    fmt_clock, fmt_thousands, icon_button, pill_button, ref_chip, short_timestamp,
    single_line_input_submit,
};
use ow_app::controller::UiMeetingDetail;
use ow_app::phase8_dtos::MeetingUpdatePatch;
use ow_meeting::export::ReaderFormat;
use rune::{Color, El, TextEdit, Tx, col, el, row, text};

pub fn copy_transcript(s: &mut AppState, tx: &mut Tx) {
    if let Some(words) = s.selected_meeting.as_ref().map(build_reader_txt) {
        s.copy_text("mtg-copy-transcript", words, tx);
        s.toast("Copied the transcript", ToastTone::Success, tx);
    }
}

pub fn edit(s: &mut AppState, mode: ReaderEditorMode) {
    if let Some(detail) = s.selected_meeting.as_ref() {
        s.mtg_deep.reader_editor = Some(MeetingReaderEditorState::open(detail, mode));
    }
}

pub fn start_rename(s: &mut AppState) {
    if let Some(title) = s.selected_meeting.as_ref().map(|m| m.title.clone()) {
        s.mtg_deep.inline_title_draft = TextEdit::new(&title);
        s.mtg_deep.inline_title_editing = true;
    }
}

fn save_rename(s: &mut AppState) {
    let title = s.mtg_deep.inline_title_draft.text.trim().to_string();
    s.mtg_deep.inline_title_editing = false;
    let backend = s.backend.clone();
    let Some(meeting) = s.selected_meeting.as_mut().filter(|_| !title.is_empty()) else {
        return;
    };
    match backend {
        Some(b) => b.update_meeting(
            meeting.id.clone(),
            MeetingUpdatePatch {
                title: Some(title),
                ..Default::default()
            },
        ),
        None => meeting.title = title,
    }
}

pub fn open_dashboard(s: &mut AppState) {
    if let (Some(b), Some(meeting)) = (s.backend.clone(), &s.selected_meeting) {
        b.open_meeting_dashboard(meeting.id.clone());
    }
}

pub fn open_folder(s: &mut AppState) {
    if let (Some(b), Some(meeting)) = (s.backend.clone(), &s.selected_meeting) {
        b.open_meeting_folder(meeting.id.clone());
    }
}

/// Deletes the open meeting, asking first unless the person turned that off.
pub fn delete(s: &mut AppState, tx: &mut Tx) {
    let Some(meeting) = s.selected_meeting.clone() else {
        return;
    };
    if s.asks_before_deleting_meeting(&meeting) {
        s.mtg_deep.delete_confirm_id = Some(meeting.id);
    } else {
        s.delete_meeting(&meeting.id, false, tx);
    }
}

/// Works out again who said what.
pub fn rerun_speakers(s: &mut AppState, tx: &mut Tx) {
    if s.mtg_deep.rerun_busy.is_some() {
        return;
    }
    if let (Some(b), Some(meeting)) = (s.backend.clone(), &s.selected_meeting) {
        b.rerun_meeting_step(meeting.id.clone(), "openai_speakers".to_string());
        s.mtg_deep.rerun_busy = Some("openai_speakers".to_string());
    } else {
        s.toast("Speaker pass requires live backend", ToastTone::Info, tx);
    }
}

/// The files a meeting can be saved as. JSON is an export of the record, not of the reader.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SaveAs {
    Markdown,
    Word,
    Pdf,
    Text,
    Html,
    Json,
}

pub const SAVE_AS: [(SaveAs, &str, &str); 6] = [
    (SaveAs::Pdf, "mtg-save-pdf", "Save as PDF…"),
    (SaveAs::Word, "mtg-save-docx", "Save as Word…"),
    (SaveAs::Markdown, "mtg-save-md", "Save as Markdown…"),
    (SaveAs::Text, "mtg-save-txt", "Save as plain text…"),
    (SaveAs::Html, "mtg-save-html", "Save as HTML…"),
    (SaveAs::Json, "mtg-exp-json", "Export JSON…"),
];

pub fn save_as(s: &mut AppState, format: SaveAs, tx: &mut Tx) {
    let Some(detail) = s.selected_meeting.as_ref() else {
        return;
    };
    let Some(b) = s.backend.clone() else {
        s.toast("Saving needs the full app", ToastTone::Info, tx);
        return;
    };
    let title = detail.title.clone();
    let (format, words) = match format {
        SaveAs::Json => {
            b.export_meeting(detail.id.clone(), "json".to_string());
            return;
        }
        SaveAs::Word => {
            b.save_reader_docx(title, build_reader_markdown(detail));
            s.mtg_deep.reader_saving = true;
            return;
        }
        SaveAs::Markdown => (ReaderFormat::Md, build_reader_markdown(detail)),
        SaveAs::Pdf => (ReaderFormat::Pdf, build_reader_markdown(detail)),
        SaveAs::Text => (ReaderFormat::Txt, build_reader_txt(detail)),
        SaveAs::Html => (ReaderFormat::Html, build_reader_html(detail)),
    };
    b.save_reader_document(title, format, words);
    s.mtg_deep.reader_saving = true;
}

#[must_use]
pub fn header(s: &AppState, t: &Theme, detail: &UiMeetingDetail) -> El {
    let read_only = detail.origin_device_name.is_some();
    let mut meta = row().gap(8.0).center_y().child(
        text(format!(
            "{} · {} · {} speaker{} · {} words · {}",
            short_timestamp(&detail.started_at),
            fmt_clock(detail.duration_sec.max(0) as u64),
            detail.speaker_count,
            if detail.speaker_count == 1 { "" } else { "s" },
            fmt_thousands(detail.word_count),
            detail.engine_label
        ))
        .font(font(13.0, 420.0).lh(17.0))
        .color(t.muted)
        .truncate()
        .min_w(0.0),
    );
    if let Some(reference) = &detail.reference {
        meta = meta.child(ref_chip(s, t, "mtg-hdr", reference));
    }

    let mut actions = row().gap(8.0).center_y();
    if let Some(scope) = detail.origin_device_id.clone() {
        let id = detail.id.clone();
        actions = actions.child(
            pill_button(
                t,
                "mtg-checkout-local",
                if s.mtg_deep.checkout_busy {
                    "Copying…"
                } else {
                    "Copy to this computer"
                },
                None,
                false,
            )
            .on_press(move |s: &mut AppState| {
                if s.mtg_deep.checkout_busy {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.mtg_deep.checkout_busy = true;
                    b.checkout_paired_meeting(scope.clone(), id.clone(), true, true);
                }
            }),
        );
    }
    actions = actions.child(
        el().key("mtg-copy-transcript")
            .role("button")
            .label("Copy transcript")
            .focusable(true)
            .h(30.0)
            .px(15.0)
            .center()
            .radius(14.0)
            .fill(t.accent)
            .hover_brightness(1.08)
            .press_brightness(0.92)
            .focus_ring(1.5, 1.0, t.focus_ring_color())
            .on_press(copy_transcript)
            .child(
                text("Copy transcript")
                    .font(font(13.0, 600.0).lh(17.0))
                    .color(Color::WHITE)
                    .a11y_hidden(),
            ),
    );
    if !read_only {
        actions = actions.child(
            row()
                .key("mtg-open-report")
                .role("button")
                .label("Open report")
                .help("Open the report in your browser")
                .focusable(true)
                .h(30.0)
                .w(50.0)
                .center()
                .fill(t.surface)
                .border(1.0, t.border)
                .radius(14.0)
                .hover_fill(t.hover)
                .focus_ring(1.5, 1.0, t.focus_ring_color())
                .on_press(open_dashboard)
                .child(rune::icon(&icons::EXTERNAL_LINK, 16.0).color(t.muted)),
        );
    }
    actions = actions
        .child(
            icon_button(t, "mtg-reader-more", "More", &icons::DOTS, t.muted, 32.0).on_press(
                |s: &mut AppState| s.open_menu(DropdownMenu::MeetingReader, "mtg-reader-more"),
            ),
        )
        .child(
            icon_button(
                t,
                "mtg-reader-close",
                "Close meeting",
                &icons::X,
                t.muted,
                32.0,
            )
            .help("Close. It stays under Past Meetings in the side panel.")
            .on_press(|s: &mut AppState| s.selected_meeting = None),
        );

    let title = if s.mtg_deep.inline_title_editing && !read_only {
        rename_row(s, t)
    } else {
        text(if detail.title.is_empty() {
            "Meeting".to_string()
        } else {
            detail.title.clone()
        })
        .font(font(20.0, 700.0).lh(24.0))
        .color(t.text)
        .wrap()
        .max_lines(2)
        .w_full()
    };
    row()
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
                .child(title)
                .child(meta),
        )
        .child(actions)
}

fn rename_row(s: &AppState, t: &Theme) -> El {
    row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            single_line_input_submit(
                t,
                "mtg-inline-title-in",
                "Meeting title",
                &s.mtg_deep.inline_title_draft,
                |s| &mut s.mtg_deep.inline_title_draft,
                |s: &mut AppState, _: &mut Tx| save_rename(s),
            )
            .grow(1.0),
        )
        .child(
            pill_button(t, "mtg-inline-title-sv", "Save", None, true)
                .on_press(|s: &mut AppState| save_rename(s)),
        )
        .child(
            icon_button(t, "mtg-inline-title-x", "Cancel", &icons::X, t.muted, 28.0)
                .on_press(|s: &mut AppState| s.mtg_deep.inline_title_editing = false),
        )
}
