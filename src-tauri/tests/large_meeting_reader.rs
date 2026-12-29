//! Cross-layer read, edit and restart checks using an isolated Python-format profile.
#[path = "large_meeting_reader/browser.rs"]
mod browser;
mod common;
#[path = "large_meeting_reader/fixture.rs"]
mod fixture;

use std::time::Instant;

use fixture::{ID, TITLE, TURNS};
use openwhisper_app_lib::controller::{AppController, UiMeetingDetail};
use serde_json::{Value, json};

fn read(controller: &AppController) -> UiMeetingDetail {
    controller.get_meeting_detail(ID).unwrap().unwrap()
}

fn verify_report(detail: &UiMeetingDetail) {
    let report = detail.reader_report.as_ref().expect("read Python report");
    assert_eq!(report.brief, "Confirm launch timing.");
    for marker in [
        "Launch schedule",
        "The launch review concluded on Friday.",
        "Launch in June",
        "Send the memo",
        "Due: Friday",
        "Café opening in June.",
    ] {
        assert!(
            report.markdown.contains(marker),
            "missing {marker} from {}",
            report.markdown
        );
    }
    assert!(detail.captured_notes_markdown.contains("Review the budget"));
}

#[test]
fn import_read_edit_all_turns_and_reopen_a_four_hour_python_meeting() {
    let h = fixture::fixture();
    let c = &h.controller;
    let started = Instant::now();
    let original = read(c);
    let first_read = started.elapsed();
    let response = serde_json::to_vec(&original).unwrap();
    let read_and_encode = started.elapsed();
    eprintln!(
        "First controller read {first_read:?}, including response serialization {read_and_encode:?}, {} bytes",
        response.len()
    );
    assert_eq!(original.title, TITLE);
    assert_eq!(original.status, "completed");
    assert_eq!(original.duration_sec, 14400);
    assert_eq!(original.segments.len(), TURNS);
    assert_eq!(original.speaker_count, 8);
    assert_eq!(original.speakers.len(), 8);
    assert_eq!(original.segments[0].text, "A brief synthetic phrase 0");
    assert_eq!(original.segments[0].speaker, "Me");
    assert_eq!(
        original.segments[3500].text,
        "A brief synthetic phrase 3500 Maya"
    );
    assert_eq!(
        original.segments[TURNS - 1].text,
        "A brief synthetic phrase 7199"
    );
    assert_eq!(original.segments[TURNS - 1].speaker, "Speaker 7");
    verify_report(&original);

    let edits: Vec<Value> = original
        .segments
        .iter()
        .map(|s| json!({"id":s.id, "text":format!("Corrected {}", s.id), "speaker":"Pat"}))
        .collect();
    let request = serde_json::to_vec(&json!({"readerEdit":{
        "revision":original.reader_revision, "title":"Saved quarterly review",
        "notes":"Reader notes — ready for review",
        "speakers":[{"key":"p_2","name":"Jordan"},{"name":"Pat"}],"lines":edits
    }}))
    .unwrap();
    let started = Instant::now();
    let patch = serde_json::from_slice(&request).unwrap();
    let decoded = started.elapsed();
    let saved = c.update_meeting(ID, patch).unwrap().unwrap();
    let committed = started.elapsed();
    let response = serde_json::to_vec(&saved).unwrap();
    let save_and_encode = started.elapsed();
    eprintln!(
        "Save {} request bytes, decode {decoded:?}, update and reread {:?}, total including {} response bytes {save_and_encode:?}",
        request.len(),
        committed - decoded,
        response.len()
    );
    assert_ne!(saved.reader_revision, original.reader_revision);
    assert_eq!(saved.speakers.len(), 9);
    assert_eq!(saved.segments.len(), TURNS);
    assert!(
        saved
            .segments
            .iter()
            .all(|s| s.text == format!("Corrected {}", s.id) && s.speaker == "Pat")
    );
    assert_eq!(saved.title, "Saved quarterly review");
    assert_eq!(saved.notes_markdown, "Reader notes — ready for review");
    verify_report(&saved);
    assert!(
        saved
            .reader_report
            .as_ref()
            .unwrap()
            .markdown
            .contains("Jordan")
    );
    assert!(
        c.update_meeting(ID, serde_json::from_slice(&request).unwrap())
            .is_err()
    );

    let started = Instant::now();
    let reopened = fixture::reopen(h);
    let restarted = started.elapsed();
    let detail = read(&reopened.controller);
    let elapsed = started.elapsed();
    eprintln!(
        "Reopen controller {restarted:?}, read from disk {:?}, total {elapsed:?}",
        elapsed - restarted
    );
    assert_eq!(detail.segments, saved.segments);
    assert_eq!(detail.notes_markdown, saved.notes_markdown);
    assert_eq!(detail.speakers, saved.speakers);
    assert_eq!(detail.reader_revision, saved.reader_revision);
    assert_eq!(detail.title, saved.title);
    verify_report(&detail);
}
