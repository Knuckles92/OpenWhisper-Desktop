//! Dictating during a meeting, the user's own assistant as note taker, and editing afterwards.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::controller::{AppController, MeetingUpdatePatch};
use openwhisper_app_lib::mcp_app_tools;
use openwhisper_app_lib::phase8_dtos::MeetingLineEdit;
use ow_ai::agents::{FakeAgentRunner, InstalledAgent, PassOutcome};
use ow_engine::{Transcript, TranscriptSegment};
use ow_meeting::capture::{AudioChannel, AudioFrame, MeetingAudioPort};
use ow_meeting::consent::{ConsentDecision, ConsentPurpose};
use serde_json::{Value, json};

fn app() -> (Arc<AppController>, TestHarness) {
    let mut h = build_harness(vec![]);
    let spare = build_harness(vec![]).controller;
    let c = Arc::new(std::mem::replace(&mut h.controller, spare));
    (c, h)
}

fn set(c: &AppController, patch: Value) {
    c.patch_core_settings(patch.as_object().unwrap()).unwrap();
}

fn tool(c: &Arc<AppController>, name: &str, args: Value) -> Result<Value, String> {
    let def = ow_automation::mcp::app_tools::find_app_tool(name).unwrap();
    let args = ow_automation::mcp::app_tools::check_arguments(def, &args)?;
    mcp_app_tools::call(c, name, &args).map_err(|e| e.to_string())
}

fn heard(text: &str) -> Transcript {
    Transcript {
        text: text.to_owned(),
        segments: vec![TranscriptSegment {
            start_s: 0.0,
            end_s: 1.0,
            text: text.to_owned(),
        }],
        ..Default::default()
    }
}

/// Three seconds of microphone, which is one piece of meeting audio.
fn speak(h: &TestHarness, start_s: f64) {
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.3; 48_000],
        start_s,
        end_s: start_s + 3.0,
    }));
}

/// Check the actual samples delivered to meeting subscribers, without queuing
/// enough audio to trigger a meeting transcription.
fn meeting_hears_mic(h: &TestHarness, start_s: f64) -> bool {
    let mut audio = h.meeting_audio.subscribe();
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.3; 320],
        start_s,
        end_s: start_s + 0.02,
    }));
    audio
        .try_recv()
        .unwrap()
        .samples_16k
        .iter()
        .any(|&s| s != 0.0)
}

fn meeting_png() -> Vec<u8> {
    ow_walkthrough::snap::RgbaImage::from_rgba(1, 1, vec![0, 0, 255, 255])
        .unwrap()
        .to_png_bytes()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn required_system_audio_open_failure_releases_lease_and_leaves_no_recovery_entry() {
    use openwhisper_app_lib::controller::ControllerError;
    use ow_meeting::MeetingError;
    let (c, h) = app();
    let recordings = tempfile::tempdir().unwrap();
    c.set_save_folder("meetings", recordings.path().to_str().unwrap(), false)
        .unwrap();
    h.meeting_audio.fail_next_system_audio_open();
    assert!(matches!(
        c.start_meeting("Preflight succeeded".into(), false).await,
        Err(ControllerError::Meeting(
            MeetingError::SystemAudioUnavailable
        ))
    ));
    assert!(c.speech_scheduler().active_lease_info().is_none());
    assert!(!h.meeting_audio.health().mic_active);
    assert!(!c.meeting_engine().is_active());
    assert!(c.list_meetings().unwrap().is_empty());
    assert!(recordings.path().read_dir().unwrap().next().is_none());

    let id = c.start_meeting("Retry".into(), false).await.unwrap().id;
    assert!(h.meeting_audio.health().loopback_active);
    assert_eq!(c.list_meetings().unwrap().len(), 1);
    assert!(recordings.path().join(&id).join("manifest.json").is_file());
    c.stop_meeting(&id).await.unwrap();
    assert!(c.speech_scheduler().active_lease_info().is_none());
    assert!(!h.meeting_audio.health().mic_active);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_storage_tracks_a_live_capture_and_its_screenshots_across_a_move() {
    let (c, h) = app();
    let main = tempfile::tempdir().unwrap();
    c.set_save_folder("main", main.path().to_str().unwrap(), false)
        .unwrap();
    let custom = tempfile::tempdir().unwrap();
    c.set_save_folder("meetings", custom.path().to_str().unwrap(), false)
        .unwrap();
    h.speech.set_responder(|_, _| Ok(heard("Above the clouds")));
    let id = c.start_meeting("Clouds".into(), false).await.unwrap().id;
    let source = custom.path().join(&id);
    assert!(source.join("manifest.json").is_file());
    let target = c.begin_meeting_screenshot(&id).unwrap();
    let png = meeting_png();
    let shot = c.keep_meeting_screenshot(&target, &png).unwrap();
    assert!(c.set_save_folder("meetings", "", true).is_err());
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    speak(&h, 0.0);
    c.stop_meeting(&id).await.unwrap();
    let inherited = main.path().join("meetings");
    std::fs::create_dir_all(inherited.join(&id)).unwrap();
    let report = c.set_save_folder("meetings", "", true).unwrap();
    assert_eq!(report.moved.meetings, 1);
    assert!(!source.exists());
    let destination = inherited.join(format!("{id}-2"));
    assert_eq!(c.meeting_audio_folder(&id).unwrap(), destination);
    assert!(c.get_meeting_detail(&id).unwrap().unwrap().has_audio);
    assert_eq!(c.read_meeting_screenshot(&id, &shot.id).unwrap(), png);
    assert!(c.delete_meeting(&id).unwrap());
    assert!(!destination.exists());
    assert!(inherited.join(&id).is_dir());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_screenshots_keep_capture_time_and_follow_the_private_recording() {
    let (c, _h) = app();
    let id = c
        .start_meeting("Screenshots".into(), false)
        .await
        .unwrap()
        .id;
    let target = c.begin_meeting_screenshot(&id).unwrap();
    assert!(c.meeting_screenshot_is_current(&target));
    let png = meeting_png();
    let dir = c.save_folders().meetings.join(&id);
    std::fs::write(dir.join(".deleted"), b"").unwrap();
    assert!(c.keep_meeting_screenshot(&target, &png).is_err());
    std::fs::remove_file(dir.join(".deleted")).unwrap();
    assert!(c.keep_meeting_screenshot(&target, &png[..24]).is_err());
    let mut oversized = png.clone();
    oversized[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(c.keep_meeting_screenshot(&target, &oversized).is_err());
    assert!(c.list_meeting_screenshots(&id).unwrap().is_empty());

    // Annotation can cross a recording-time boundary. Preserve the time at opening.
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let later = c.begin_meeting_screenshot(&id).unwrap();
    assert!(later.seconds > target.seconds);
    let first = c.keep_meeting_screenshot(&target, &png).unwrap();
    assert_eq!(first.seconds, target.seconds);
    let second = c.keep_meeting_screenshot(&later, &png).unwrap();
    let third = c.keep_meeting_screenshot(&later, &png).unwrap();
    assert_ne!(second.id, third.id);
    let shots = c.list_meeting_screenshots(&id).unwrap();
    assert_eq!(shots.len(), 3);
    assert_eq!(shots[0], first);
    assert_eq!(shots[1].seconds, shots[2].seconds);
    assert!(shots[1].id < shots[2].id);
    let store = c.meeting_engine().active_store().unwrap();
    let shared = serde_json::to_string(&store.snapshot()).unwrap();
    assert!(!shared.contains(&first.id));
    assert!(!shared.contains("snap-"));
    let name = format!("snap-{:09}-{}.png", first.seconds, first.id);
    assert_eq!(std::fs::read(dir.join(&name)).unwrap(), png);
    assert!(
        c.read_meeting_screenshot(&id, &format!("../{name}"))
            .is_err()
    );
    assert!(c.begin_meeting_screenshot("another").is_err());
    c.pause_meeting(&id).unwrap();
    assert!(!c.meeting_screenshot_is_current(&later));
    assert!(c.begin_meeting_screenshot(&id).is_err());
    c.resume_meeting(&id).unwrap();
    assert!(c.keep_meeting_screenshot(&later, &png).is_err());
    let pending = c.begin_meeting_screenshot(&id).unwrap();
    c.stop_meeting(&id).await.unwrap();
    assert!(c.keep_meeting_screenshot(&pending, &png).is_err());
    assert_eq!(c.list_meeting_screenshots(&id).unwrap(), shots);
    assert_eq!(c.read_meeting_screenshot(&id, &first.id).unwrap(), png);
    std::fs::write(dir.join(&name), &png[..png.len() - 12]).unwrap();
    assert!(c.read_meeting_screenshot(&id, &first.id).is_err());
    assert!(c.delete_meeting(&id).unwrap());
    assert!(!dir.exists());
    assert!(c.keep_meeting_screenshot(&pending, &png).is_err());
    assert!(!dir.exists());
    assert!(c.read_meeting_screenshot(&id, &first.id).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_dictation_works_in_a_meeting_and_stays_out_of_it() {
    let (c, h) = app();
    let meeting = c.start_meeting("Standup".into(), false).await.unwrap();
    for (mode, kept) in [("private", false), ("shared", true)] {
        set(&c, json!({ "meeting_quick_record": mode }));
        c.start_dictation().unwrap();
        let expected = if kept {
            "Quick Record · Shared"
        } else {
            "Quick Record · Private"
        };
        let (_, overlay) = h
            .emitter
            .events()
            .into_iter()
            .rev()
            .find(|(key, payload)| key == "overlay:state" && payload["state"] == "Recording")
            .unwrap();
        assert_eq!(overlay["recordingDestination"], expected);
        speak(&h, if kept { 3.02 } else { 0.0 });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let loud = h.meeting_audio.health().mic_rms > 0.0;
        assert_eq!(loud, kept, "{mode}");
        h.speech.push_response(Ok(heard("a private thought")));
        let done = c.stop_dictation().unwrap();
        assert!(done.entry.is_some(), "{mode} dictation is saved");
        if !kept {
            assert!(meeting_hears_mic(&h, 3.0), "unmuted after successful stop");
        }
    }
    assert!(c.meeting_engine().is_active());
    assert!(
        h.playback.records().is_empty(),
        "meeting recorded a dictation cue"
    );
    c.stop_meeting(&meeting.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_mic_covers_post_roll_and_releases_on_cancel_and_capture_errors() {
    let (backend, injector) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_audio(vec![], false, backend, None);
    let c = &h.controller;
    let meeting = c.start_meeting("Standup".into(), false).await.unwrap();
    set(c, json!({ "meeting_quick_record": "private" }));

    c.start_dictation().unwrap();
    assert!(!meeting_hears_mic(&h, 0.0));
    c.cancel_dictation().unwrap();
    assert!(meeting_hears_mic(&h, 0.1), "unmuted after cancel");

    c.start_dictation().unwrap();
    assert!(injector.push_frames(vec![0.2; 3200]));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| c.stop_dictation());
        // Processing begins at Stop. Without a quiet tail the manual stream
        // remains open for post-roll until the fake device reports an error.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !h.emitter.events().iter().any(|(event, payload)| {
            event == "overlay:state" && payload["processingStage"] == "processing"
        }) {
            assert!(std::time::Instant::now() < deadline, "Stop did not begin");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !meeting_hears_mic(&h, 0.2),
            "private tail reached the meeting"
        );
        assert!(injector.trigger_error("microphone disconnected"));
        assert!(worker.join().unwrap().is_err());
    });
    assert!(meeting_hears_mic(&h, 0.3), "unmuted after capture failure");

    h.audio
        .set_open_failure("fake-mic-0", "microphone unavailable");
    assert!(c.start_dictation().is_err());
    assert!(meeting_hears_mic(&h, 0.4), "unmuted after failed open");
    c.stop_meeting(&meeting.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_users_assistant_can_take_the_notes() {
    let (c, _h) = app();
    let built_in = c.start_meeting("Built in".into(), false).await.unwrap();
    let request = json!({ "request_id": "x" });
    assert!(tool(&c, "complete_meeting_note_adjustment", request).is_err());
    c.stop_meeting(&built_in.id).await.unwrap();

    set(&c, json!({ "meeting_agent_core": "none" }));
    let meeting = c.start_meeting("Mine".into(), false).await.unwrap();
    let asking = {
        let c = Arc::clone(&c);
        tokio::spawn(async move { c.request_meeting_note("Add the budget").await })
    };
    let mut waiting = Value::Null;
    for _ in 0..100 {
        let context = tool(&c, "get_meeting_intelligence_context", json!({})).unwrap();
        waiting = context["external_agent"]["pending_note_requests"][0].clone();
        if waiting["text"] == "Add the budget" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let request = waiting["request_id"]
        .as_str()
        .expect("a request is waiting");
    tool(
        &c,
        "complete_meeting_note_adjustment",
        json!({ "request_id": request }),
    )
    .unwrap();
    asking.await.unwrap().unwrap();
    c.stop_meeting(&meeting.id).await.unwrap();
}

#[test]
fn meeting_reader_keeps_agent_metadata_separate_and_resolves_the_saved_folder_without_audio() {
    use ow_db::history::RecordAnnotationEdit as MeetingAnnotationEdit;
    use ow_db::history::{AnnotationInput, ExternalRef, HistoryRepository};
    use ow_db::meetings::NewMeeting;

    let h = build_harness(vec![]);
    let c = &h.controller;
    let folder = tempfile::tempdir().unwrap();
    let row = c
        .meetings_repo()
        .create(NewMeeting {
            title: "Team update".into(),
            status: Some("completed".into()),
            summary: "Original report".into(),
            notes: "Saved notes".into(),
            spool_dir: Some(folder.path().to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    let id = &row.id;
    let history = HistoryRepository::new(c.database().clone());
    history
        .save_annotation(
            "meeting",
            id,
            AnnotationInput {
                author: Some("Assistant".into()),
                external_refs: vec![ExternalRef {
                    system: "Tracker".into(),
                    id: "123".into(),
                    label: None,
                    url: None,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let detail = || c.get_meeting_detail(id).unwrap().unwrap();
    let original = detail();
    assert!(original.has_recording_folder && !original.has_audio);
    let summary = |q| {
        c.meeting_sidebar_search(false, 100, 0, q)
            .unwrap()
            .pop()
            .unwrap()
            .item
    };
    let card = summary("Saved notes");
    assert!(card.content_match);
    assert_eq!(card.has_recording_folder, Some(true));
    assert_eq!(card.has_audio, Some(false));
    assert_eq!(c.meeting_audio_folder(id).unwrap(), folder.path());
    let saved = c
        .annotate_meeting(
            id,
            MeetingAnnotationEdit::Save {
                summary: "Agent summary".into(),
                notes: "Follow up".into(),
                tags: vec!["budget".into()],
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(saved.author.as_deref(), Some("Assistant"));
    assert_eq!(saved.external_refs[0].id, "123");
    assert!(
        !summary("Follow up").content_match,
        "Agent Notes remain private"
    );
    assert_eq!(detail().agent_annotation, Some(saved));
    assert_eq!(detail().notes_markdown, original.notes_markdown);
    assert_eq!(detail().summary_markdown, original.summary_markdown);
    c.annotate_meeting(id, MeetingAnnotationEdit::Clear)
        .unwrap();
    assert!(detail().agent_annotation.is_none());
    assert!(
        c.annotate_meeting("missing", MeetingAnnotationEdit::Clear)
            .is_err()
    );
    folder.close().unwrap();
    assert!(!detail().has_recording_folder);
    assert_eq!(summary("").has_recording_folder, Some(false));
    assert!(c.meeting_audio_folder(id).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_title_and_three_notes_survive_summary_changes_and_saved_edits() {
    let (c, _h) = app();
    let id = c.start_meeting("Standup".into(), false).await.unwrap().id;
    let store = c.meeting_engine().active_store().unwrap();
    let edit = |patch| c.update_meeting(&id, patch).unwrap().unwrap();
    let renamed = edit(MeetingUpdatePatch {
        title: Some("Planning".into()),
        meeting_brief: Some("Decide dates".into()),
        ..Default::default()
    });
    assert_eq!(renamed.title, "Planning");
    assert_eq!(store.snapshot().title, "Planning");
    assert_eq!(store.snapshot().meeting_brief, "Decide dates");
    c.pause_meeting(&id).unwrap();
    let texts = ["First note", "Second note", "Third note"];
    for (i, text) in texts.iter().enumerate() {
        store.update_runtime(|s| s.rolling_summary = format!("Summary {i}"));
        let updated = edit(MeetingUpdatePatch {
            add_live_note: Some((*text).into()),
            ..Default::default()
        });
        assert_eq!(updated.summary_markdown, format!("Summary {i}"));
        assert!(updated.notes_markdown.is_empty());
        for previous in &texts[..=i] {
            assert_eq!(
                updated.captured_notes_markdown.matches(*previous).count(),
                1
            );
        }
    }
    let snapshot = store.snapshot();
    let notes = &snapshot.cards["user_notes"];
    assert_eq!(notes.len(), 3);
    for (note, text) in notes.iter().zip(texts) {
        assert_eq!(note.text, text);
        assert_eq!(note.author_id.as_deref(), Some("p_me"));
        assert!(note.data["start_s"].is_number());
        assert_eq!(note.data["start_s"], notes[0].data["start_s"]);
    }
    c.resume_meeting(&id).unwrap();
    let done = c.stop_meeting(&id).await.unwrap().unwrap();
    assert_eq!(done.title, "Planning");
    for note in texts {
        assert!(done.captured_notes_markdown.contains(note));
    }
    assert!(
        c.update_meeting(
            &id,
            MeetingUpdatePatch {
                add_live_note: Some("Too late".into()),
                ..Default::default()
            }
        )
        .is_err()
    );

    let saved =
        ow_meeting::state::MeetingStateStore::open_from_db(c.meetings_repo().clone(), &id).unwrap();
    saved.update_runtime(|s| {
        s.rolling_summary = "Final report".into();
        for status in ["ready", "pending"] {
            s.custom_reports
                .push(ow_meeting::state::CustomReportRecord {
                    id: format!("r_{status}"),
                    request: "Budget".into(),
                    title: "Budget".into(),
                    status: status.into(),
                    markdown: format!("Budget is {status}"),
                    error: None,
                    sources: Vec::new(),
                    created_at: s.started_at.clone(),
                    updated_at: s.started_at.clone(),
                });
        }
    });
    for text in ["My notes", "Revised notes", ""] {
        let updated = edit(MeetingUpdatePatch {
            notes: Some(text.into()),
            ..Default::default()
        });
        assert_eq!(updated.notes_markdown, text);
        assert_eq!(updated.summary_markdown, "Final report");
        saved.update_runtime(|s| s.topic.push('x'));
        let reopened = c.get_meeting_detail(&id).unwrap().unwrap();
        assert_eq!(reopened.notes_markdown, text);
        assert_eq!(
            reopened.captured_notes_markdown,
            done.captured_notes_markdown
        );
        assert_eq!(reopened.summary_markdown, "Final report");
        let report = reopened.reader_report.as_ref().unwrap();
        assert_eq!(report.brief, "Decide dates");
        assert!(report.markdown.contains("## Summary\n\nFinal report"));
        assert_eq!(report.markdown.matches("Second note").count(), 1);
        assert!(report.markdown.contains("Budget is ready"));
        assert!(!report.markdown.contains("Budget is pending"));
        assert!(!report.markdown.contains("## Transcript"));
        if !text.is_empty() {
            assert!(report.markdown.contains(text));
            let md = c.export_meeting(&id, "md", None).unwrap().content.unwrap();
            for expected in [text, "Final report", "Second note", "Decide dates"] {
                assert!(md.contains(expected));
            }
        }
    }
}

#[test]
fn reader_commits_speakers_and_multiple_turns_together_or_leaves_everything_alone() {
    use ow_db::meetings::{NewMeeting, NewMeetingSegment};

    let h = build_harness(vec![]);
    let c = &h.controller;
    let repo = c.meetings_repo();
    let row = repo
        .create(NewMeeting {
            title: "Original".into(),
            status: Some("ended".into()),
            summary: "Separate report".into(),
            ..Default::default()
        })
        .unwrap();
    let id = &row.id;
    for seq in 1..=3 {
        repo.add_segment(NewMeetingSegment {
            meeting_id: id.clone(),
            seq,
            text: format!("Turn {seq}"),
            channel: Some("mic".into()),
            start_ms: seq * 1000,
            end_ms: seq * 1000 + 500,
            ..Default::default()
        })
        .unwrap();
    }
    let detail = || c.get_meeting_detail(id).unwrap().unwrap();
    let save = |edit: Value| {
        c.update_meeting(
            id,
            serde_json::from_value(json!({"readerEdit":edit})).unwrap(),
        )
    };
    let original = detail();
    let ids: Vec<_> = original.segments.iter().map(|s| s.id.as_str()).collect();
    let mut draft = json!({
        "revision":original.reader_revision,"title":"Planning","notes":"Edited notes",
        "speakers":[{"name":"Sam"},{"name":"Pat"}],
        "lines":[{"id":ids[0],"text":"One","speaker":"Sam"},{"id":"missing","text":"Two","speaker":"Sam"}]
    });
    assert!(save(draft.clone()).is_err());
    assert_eq!(detail().title, "Original");
    assert!(repo.list_speakers(id).unwrap().is_empty());
    assert_eq!(detail().segments, original.segments);
    draft["lines"][1]["id"] = json!(ids[1]);
    let edited = save(draft.clone()).unwrap().unwrap();
    assert_eq!(edited.title, "Planning");
    assert_eq!(edited.notes_markdown, "Edited notes");
    assert_eq!(edited.summary_markdown, "Separate report");
    assert_eq!(edited.speakers.len(), 2);
    assert_eq!(edited.segments[0].text, "One");
    assert_eq!(edited.segments[1].text, "Two");
    assert_eq!(edited.segments[1].speaker, "Sam");
    assert_eq!(edited.segments[2].text, "Turn 3");
    let unused = edited.speakers.iter().find(|s| s.name == "Pat").unwrap();
    let updated = save(json!({
        "revision":edited.reader_revision,
        "speakers":[{"key":unused.key,"name":"Alex"}],
        "lines":[{"id":ids[0],"useChannel":true},{"id":ids[2],"speaker":"Alex"}]
    }))
    .unwrap()
    .unwrap();
    assert_eq!(updated.segments[0].speaker, "You");
    assert_eq!(updated.segments[2].speaker, "Alex");
    assert_eq!(updated.segments[2].speaker_key, unused.key);
    assert!(
        repo.list_segments(id)
            .unwrap()
            .iter()
            .all(|s| s.speaker_pinned)
    );
    assert_eq!(detail().notes_markdown, "Edited notes");
    let cleared = save(json!({"revision":updated.reader_revision,"notes":""}))
        .unwrap()
        .unwrap();
    assert_eq!(cleared.notes_markdown, "");
    assert_eq!(detail().summary_markdown, "Separate report");
    draft["revision"] = json!("stale");
    assert!(save(draft).is_err());
    assert_eq!(detail().segments, updated.segments);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_meeting_can_be_corrected() {
    let (c, h) = app();
    let meeting = c.start_meeting("Review".into(), false).await.unwrap();
    h.speech
        .set_responder(|_, _| Ok(heard("we ship on fry day")));
    speak(&h, 0.0);
    for _ in 0..200 {
        if !c
            .meetings_repo()
            .list_segments(&meeting.id)
            .unwrap()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let done = c.stop_meeting(&meeting.id).await.unwrap().unwrap();
    assert_eq!(done.segments.len(), 1, "one piece of speech is one line");
    let line = &done.segments[0];
    assert_eq!(line.speaker, "Me");
    let edited = c
        .update_meeting(
            &meeting.id,
            MeetingUpdatePatch {
                edit_line: Some(MeetingLineEdit {
                    id: line.id.clone(),
                    text: Some("We ship on Friday.".to_owned()),
                    speaker: Some("Sam".to_owned()),
                }),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(edited.segments[0].text, "We ship on Friday.");
    assert_eq!(edited.segments[0].speaker, "Sam");
    let gone = MeetingUpdatePatch {
        edit_line: Some(MeetingLineEdit {
            id: "missing".to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(c.update_meeting(&meeting.id, gone).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn developer_demo_seeds_a_real_meeting_and_ends_without_speech_or_capture() {
    let (c, h) = app();
    let start =
        || c.start_desktop_meeting_capture(String::new(), false, true, Some(false), false, true);
    assert!(
        start()
            .await
            .unwrap_err()
            .to_string()
            .contains("Developer mode")
    );
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        developer_mode: Some(true),
        ..Default::default()
    })
    .unwrap();
    // The configured meeting model would fail to load on a normal start.
    set(
        &c,
        json!({ "meeting_speech_separate": true, "meeting_asr_model": "small" }),
    );
    let detail = start().await.unwrap();
    assert_eq!(detail.title, "Demo Planning Sync");
    assert_eq!(detail.engine_label, "Demo meeting");
    assert_eq!(detail.segments.len(), 25);
    assert_eq!(detail.speaker_count, 3);
    assert!(detail.duration_sec >= 376);
    assert!(!detail.has_audio);
    assert!(!detail.has_insights);
    assert!(detail.capture.unwrap().message.contains("no audio"));
    assert!(!h.meeting_audio.health().mic_active);
    let engine = c.meeting_engine();
    let state = engine.active_store().unwrap().snapshot();
    assert_eq!(state.participants.len(), 3);
    assert_eq!(state.topic, "Q3 roadmap and June beta");
    assert!(state.rolling_summary.contains("FastAPI"));
    assert_eq!(state.questions.len(), 1);
    let decision = &state.cards["decisions"][0];
    assert!(decision.confirmed && decision.pinned);
    assert_eq!(
        decision.evidence,
        [detail.segments[5].id.clone(), detail.segments[6].id.clone()]
    );
    for key in ["action_items", "risks", "key_points", "timeline"] {
        assert_eq!(state.cards[key].len(), 1, "{key}");
    }
    assert!(start().await.is_err());
    h.meeting_audio.fail_next_pause_change();
    engine.pause().unwrap();
    engine.resume().unwrap();
    let saved = c.stop_meeting(&detail.id).await.unwrap().unwrap();
    assert_eq!(saved.status, "completed");
    assert_eq!(saved.segments.len(), 25);
    assert!(!saved.has_audio);
    assert!(saved.duration_sec >= 376);
    assert!(!engine.is_active());
    // All three desktop export actions read the completed meeting.
    let content = |format| {
        c.export_meeting(&saved.id, format, None)
            .unwrap()
            .content
            .unwrap()
    };
    let data: Value = serde_json::from_str(&content("json")).unwrap();
    assert_eq!(data["format_version"], 1);
    assert_eq!(data["meeting"]["id"], saved.id);
    assert_eq!(data["meeting"]["asr_model"], "Demo meeting");
    assert_eq!(data["segments"].as_array().unwrap().len(), 25);
    assert!(content("md").contains("**[high]** Vendor delay"));
    assert!(content("txt").contains("[00:00:04] Me: Welcome everyone."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn developer_demo_uses_consent_and_runs_polish_and_report_on_end() {
    let (mut h, runner) = with_backup(ConsentDecision::Approved);
    let spare = build_harness(vec![]).controller;
    let c = Arc::new(std::mem::replace(&mut h.controller, spare));
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        developer_mode: Some(true),
        ..Default::default()
    })
    .unwrap();
    set(
        &c,
        json!({
            "meeting_agent_core":"codex", "meeting_backup_agent":"",
            "meeting_end_redecode":true, "meeting_end_polish":true, "meeting_end_report":true,
            "meeting_redecode_coverage_guard":true
        }),
    );
    assert_eq!(
        c.get_core_settings()["meeting_redecode_coverage_guard"],
        true
    );
    let transcriptions = h.speech.transcribe_calls();
    reply(&runner, "Polish");
    reply(&runner, "# Final report");
    let demo = c
        .start_desktop_meeting_capture(String::new(), true, false, Some(false), false, true)
        .await
        .unwrap();
    assert!(demo.has_insights);
    let approvals = h.consent_gate.insights_requests();
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0].meeting_id, demo.id);
    assert_eq!(approvals[0].meeting_title, demo.title);
    assert_eq!(approvals[0].purpose, ConsentPurpose::StartLiveInsights);
    let saved = c.stop_meeting(&demo.id).await.unwrap().unwrap();
    assert_eq!(h.speech.transcribe_calls(), transcriptions);
    assert_eq!(saved.finalization_status.as_deref(), Some("complete"));
    let calls = runner.recorded_requests();
    assert_eq!(calls.len(), 2);
    for req in calls {
        assert!(
            req.user_prompt
                .contains("Thanks for making time for this planning sync.")
        );
        assert!(req.user_prompt.contains("Talk Friday."));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_meeting_model_that_is_not_downloaded_is_reported() {
    let (c, _h) = app();
    set(
        &c,
        json!({ "meeting_speech_separate": true, "meeting_asr_model": "small" }),
    );
    let err = c
        .start_meeting("Own model".into(), false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Whisper Small"), "{err}");
    assert!(!c.meeting_engine().is_active());
    set(&c, json!({ "meeting_asr_source": "remote" }));
    set(&c, json!({ "meeting_speech_separate": false }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_note_choices_apply_to_one_meeting_only() {
    let (c, _h) = app();
    set(&c, json!({ "meeting_agent_core": "none" }));
    for (choice, active) in [(Some(false), false), (Some(true), true), (None, true)] {
        let meeting = c
            .start_meeting_session("Meeting".into(), false, false, choice)
            .await
            .unwrap();
        assert_eq!(c.meeting_engine().external_notes().is_some(), active);
        assert!(!meeting.has_insights);
        c.stop_meeting(&meeting.id).await.unwrap();
    }
    assert!(
        c.start_meeting_session("Both".into(), true, false, Some(true))
            .await
            .is_err()
    );
    assert!(!c.meeting_engine().is_active());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_prompt_connects_a_local_agent_and_revocation_takes_effect_live() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    use ow_automation::mcp::setup::MeetingAgentAction::*;
    use ow_platform::clipboard::ClipboardPort;

    let (c, h) = app();
    c.servers().set_port_overrides(ServerPortOverrides {
        mcp_port: Some(0),
        ..Default::default()
    });
    set(
        &c,
        json!({"api_live_events": false, "api_meeting_intelligence": false}),
    );
    let initial = c.core_settings_snapshot();
    let before = c.servers().meeting_agent_access(&initial);
    assert!(!before.running);
    assert!(c.configure_meeting_agent(CopyPrompt).await.is_err());
    assert!(c.configure_meeting_agent(AllowWrites).await.is_err());
    assert!(
        c.configure_meeting_agent(EnableAndCopy {
            confirmed_url: "http://127.0.0.1:12345/mcp".into(),
            include_connection: true
        })
        .await
        .is_err()
    );
    assert!(!c.get_server_statuses().mcp_server.running);
    h.clipboard.simulate_external_copy("unchanged");

    let running = c
        .configure_meeting_agent(EnableAndCopy {
            confirmed_url: before.url,
            include_connection: true,
        })
        .await
        .unwrap();
    assert!(running.running && running.writes && running.live_events);
    assert!(running.url.ends_with("/mcp"));
    let prompt = h.clipboard.read_text().unwrap().unwrap();
    assert!(prompt.contains(&running.url) && prompt.contains("patch_meeting_state"));
    let token = prompt
        .split_once("Authorization: Bearer ")
        .unwrap()
        .1
        .split_once(". Save")
        .unwrap()
        .0;
    assert!(!serde_json::to_string(&running).unwrap().contains(token));
    assert!(
        h.emitter
            .events()
            .iter()
            .all(|(_, value)| !value.to_string().contains(token))
    );
    let current = c.core_settings_snapshot();
    assert_eq!(
        initial.meetings.meeting_agent_core,
        current.meetings.meeting_agent_core
    );
    assert!(!current.automation.api_control_meetings && !current.automation.api_control_recording);

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let activity = || {
        client.post(&running.url).bearer_auth(token)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"report_meeting_agent_activity","arguments":{"label":"Following the discussion"}
        }})).send()
    };
    let meeting = c.start_meeting("Fixture".into(), false).await.unwrap();
    let reply: Value = activity()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        reply["result"]
            .to_string()
            .contains("Following the discussion"),
        "{reply}"
    );
    c.configure_meeting_agent(CopyPrompt).await.unwrap();
    let clean = h.clipboard.read_text().unwrap().unwrap();
    assert!(clean.contains(&meeting.id) && clean.contains("get_meeting_intelligence_context"));
    assert!(
        !clean.contains(token) && !clean.contains("Authorization") && !clean.contains(&running.url)
    );

    let off = c.configure_meeting_agent(DisableWrites).await.unwrap();
    assert!(off.running && off.live_events && !off.writes);
    let denied: Value = activity().await.unwrap().json().await.unwrap();
    assert!(
        denied["result"]["isError"] == true || denied["error"].is_object(),
        "{denied}"
    );
    assert!(c.configure_meeting_agent(CopyPrompt).await.is_err());
    assert!(c.configure_meeting_agent(AllowWrites).await.unwrap().writes);
    let again: Value = activity().await.unwrap().json().await.unwrap();
    assert!(
        again["result"]
            .to_string()
            .contains("Following the discussion")
    );
    h.clipboard.fail_next_write("busy");
    assert!(c.configure_meeting_agent(CopyPrompt).await.is_err());
    assert!(c.get_server_statuses().mcp_server.running);
    c.stop_meeting(&meeting.id).await.unwrap();
    c.set_server_enabled("mcp_server", false).await.unwrap();
    assert!(c.configure_meeting_agent(CopyPrompt).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_agent_setup_keeps_permissions_and_clipboard_unchanged() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    use ow_automation::mcp::setup::MeetingAgentAction::EnableAndCopy;
    use ow_platform::clipboard::ClipboardPort;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (c, h) = app();
    c.servers().set_port_overrides(ServerPortOverrides {
        mcp_port: Some(port.local_addr().unwrap().port()),
        ..Default::default()
    });
    h.clipboard.simulate_external_copy("untouched");
    let before = c
        .servers()
        .meeting_agent_access(&c.core_settings_snapshot());
    assert!(
        c.configure_meeting_agent(EnableAndCopy {
            confirmed_url: before.url.clone(),
            include_connection: true,
        })
        .await
        .is_err()
    );
    assert_eq!(
        before,
        c.servers()
            .meeting_agent_access(&c.core_settings_snapshot())
    );
    assert!(h.clipboard.read_text().unwrap().as_deref() == Some("untouched"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_details_use_the_current_listener_and_never_expose_a_token_in_previews() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    use ow_automation::mcp::setup::McpSetupKind::*;
    use ow_platform::clipboard::ClipboardPort;
    let (c, h) = app();
    c.servers().set_port_overrides(ServerPortOverrides {
        mcp_port: Some(0),
        ..Default::default()
    });
    assert!(c.copy_mcp_setup(Token, "").is_err());
    let server = c.set_server_enabled("mcp_server", true).await.unwrap();
    let url = format!("{}/mcp", server.url.unwrap());
    assert!(c.copy_mcp_setup(Token, "http://127.0.0.1:1/mcp").is_err());
    assert!(h.clipboard.read_text().unwrap().is_none());
    c.copy_mcp_setup(Token, &url).unwrap();
    let token = h.clipboard.read_text().unwrap().unwrap();
    assert!(token.len() >= 32);
    assert!(Curl.for_clipboard(&url, "here", "unquoted$input").is_err());
    c.copy_mcp_setup(Curl, &url).unwrap();
    let example = h.clipboard.read_text().unwrap().unwrap();
    assert!(example.contains(&token) && example.ends_with("/v1/events"));
    assert!(!example.contains("/mcp/v1/"));
    let events = c
        .event_bus()
        .subscribe(None, ow_automation::hooks::event_bus::LABEL_SSE);
    let channel = c
        .event_bus()
        .subscribe(None, ow_automation::hooks::event_bus::LABEL_CLAUDE_CHANNEL);
    let connections = c.mcp_connections().unwrap();
    assert_eq!((connections.programs, connections.channels), (1, 1));
    assert_eq!(connections.subscriptions, 0);
    assert_eq!(c.clear_mcp_subscriptions().unwrap(), 0);
    let config: Value = serde_json::from_str(&connections.channel_config).unwrap();
    assert_eq!(
        config["mcpServers"]["openwhisper"]["args"],
        json!(["--channel"])
    );
    assert!(!connections.channel_config.contains(&token));
    drop((events, channel));
    assert_eq!(c.mcp_connections().unwrap().channels, 0);
    if std::env::var_os("OPENWHISPER_API_TOKEN").is_none() {
        let saved = c
            .credential_store()
            .get("OpenWhisper", "OPENWHISPER_RUST_MCP_TOKEN")
            .unwrap();
        assert!(saved.as_deref() == Some(token.as_str()));
    }
    for kind in [Prompt, Claude, Cursor, Chatgpt] {
        let preview = kind.preview(&url, "here");
        assert!(preview.contains("••••••••••••") && !preview.contains(&token));
        c.copy_mcp_setup(kind, &url).unwrap();
        let copy = h.clipboard.read_text().unwrap().unwrap();
        assert!(copy.contains(&url) && copy.contains(&token));
        if kind == Cursor {
            let config: Value = serde_json::from_str(&copy).unwrap();
            let header = &config["mcpServers"]["openwhisper"]["headers"]["Authorization"];
            assert!(header == &format!("Bearer {token}"));
        }
    }
    assert!(
        Claude
            .for_clipboard(&url, "here", "unquoted$input")
            .is_err()
    );
    c.set_server_enabled("mcp_server", false).await.unwrap();
    assert!(c.copy_mcp_setup(Token, &url).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_agent_save_failure_only_stops_the_listener_it_started() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    use ow_automation::mcp::setup::MeetingAgentAction::EnableAndCopy;
    use ow_platform::clipboard::ClipboardPort;
    let h = common::make_harness(vec![], true);
    let c = Arc::new(h.controller);
    c.servers().set_port_overrides(ServerPortOverrides {
        mcp_port: Some(0),
        ..Default::default()
    });
    // A directory at this isolated profile's settings path prevents an atomic save.
    std::fs::create_dir(c.paths().settings_file()).unwrap();
    for already_running in [false, true] {
        if already_running {
            c.set_server_enabled("mcp_server", true).await.unwrap();
        }
        let before = c
            .servers()
            .meeting_agent_access(&c.core_settings_snapshot());
        let result = c
            .configure_meeting_agent(EnableAndCopy {
                confirmed_url: before.url.clone(),
                include_connection: true,
            })
            .await;
        assert!(result.unwrap_err().contains("Could not save"));
        assert!(c.paths().settings_file().is_dir());
        assert_eq!(
            before,
            c.servers()
                .meeting_agent_access(&c.core_settings_snapshot())
        );
        assert!(h.clipboard.read_text().unwrap().is_none());
    }
    c.set_server_enabled("mcp_server", false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_and_resumed_meetings_show_the_capture_clock_when_reopened() {
    let (c, _h) = app();
    let id = c
        .start_meeting("Paused timer".into(), false)
        .await
        .unwrap()
        .id;
    c.pause_meeting(&id).unwrap();
    // Simulate a long wall-clock pause without waiting or changing the system clock.
    c.database()
        .with_conn(|conn| {
            conn.execute(
                "UPDATE meetings SET started_at = '2024-01-01T00:00:00Z' WHERE id = ?1",
                [&id],
            )?;
            Ok(())
        })
        .unwrap();
    let paused = c.get_meeting_detail(&id).unwrap().unwrap();
    assert_eq!(paused.status, "paused");
    assert_eq!(
        Some(paused.duration_sec),
        c.meeting_engine().elapsed_seconds(&id)
    );
    c.resume_meeting(&id).unwrap();
    let resumed = c.get_meeting_detail(&id).unwrap().unwrap();
    assert_eq!(resumed.status, "live");
    assert!(resumed.duration_sec < 3600);
    c.stop_meeting(&id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protect_live_spool_and_recover_a_failed_save_without_restarting() {
    let (c, h) = app();
    h.speech
        .set_responder(|_, _| Ok(heard("A recoverable meeting")));
    let first = c.start_meeting("Keep this".into(), false).await.unwrap();
    let dir = c.save_folders().meetings.join(&first.id);
    speak(&h, 0.0);
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    for action in ["recover", "discard"] {
        assert!(!c.resolve_recoverable_meeting(&first.id, action).unwrap().ok);
        assert!(dir.join("manifest.json").is_file());
    }
    // A directory occupying the WAV destination simulates a failed final write.
    let target = dir.join("session_mic.wav");
    std::fs::create_dir(&target).unwrap();
    let result = c.stop_meeting(&first.id).await;
    assert!(
        result.is_err(),
        "Expected a failed WAV save, got {result:?}"
    );
    assert!(dir.join("session_mic.pcm").metadata().unwrap().len() > 0);
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, first.id);
    assert_eq!(
        c.get_meeting_detail(&first.id).unwrap().unwrap().status,
        "needs_recovery"
    );
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(event, payload)| event == "meeting:recoverable"
                && payload["meetings"][0]["id"] == first.id)
    );
    let second = c.start_meeting("Keep going".into(), false).await.unwrap();
    assert_eq!(c.list_recoverable_meetings().unwrap().len(), 1);
    c.stop_meeting(&second.id).await.unwrap();
    std::fs::remove_dir(&target).unwrap();
    let recovered = c.resolve_recoverable_meeting(&first.id, "recover").unwrap();
    assert!(recovered.ok);
    assert_eq!(recovered.detail.unwrap().status, "completed");
    assert!(target.is_file());
    assert_eq!(
        c.meetings_repo().list_segments(&first.id).unwrap()[0].text,
        "A recoverable meeting"
    );
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incomplete_final_pass_keeps_the_live_transcript_and_reports_a_warning() {
    let (c, h) = app();
    set(&c, json!({"meeting_end_redecode": true}));
    h.speech.push_response(Ok(heard("Saved draft")));
    h.speech
        .push_response(Err(ow_engine::EngineError::Inference(
            "Offline decode failed".into(),
        )));
    let first = c
        .start_meeting("Preserve draft".into(), false)
        .await
        .unwrap();
    speak(&h, 0.0);
    let result = c.stop_meeting(&first.id).await.unwrap().unwrap();
    assert_eq!(result.status, "completed");
    assert_eq!(result.finalization_status.as_deref(), Some("incomplete"));
    assert_eq!(
        c.meetings_repo().list_segments(&first.id).unwrap()[0].text,
        "Saved draft"
    );
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(event, payload)| event == "meeting:updated"
                && payload["finalizationStatus"] == "incomplete")
    );
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    h.speech.push_response(Ok(heard("Successful retry")));
    let retry = c
        .rerun_meeting_step(&first.id, "retranscribe")
        .await
        .unwrap();
    assert!(retry.ok);
    let fresh = retry.detail.unwrap();
    assert_eq!(fresh.finalization_status.as_deref(), Some("complete"));
    assert_eq!(fresh.segments[0].text, "Successful retry");
    let checklist = fresh.finalization.unwrap();
    assert!(
        checklist
            .steps
            .iter()
            .any(|s| s.key == "redecode" && s.status == "done")
    );
    assert!(
        checklist
            .steps
            .iter()
            .any(|s| s.key == "speaker_id" && s.status == "skipped")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_live_decode_offers_recovery_and_skips_the_final_pass() {
    let (c, h) = app();
    set(&c, json!({"meeting_end_redecode": true}));
    h.speech
        .push_response(Err(ow_engine::EngineError::Inference(
            "Temporary failure".into(),
        )));
    h.speech
        .push_response(Ok(heard("Recovered with local speech")));
    let first = c
        .start_meeting("Keep the audio".into(), false)
        .await
        .unwrap();
    speak(&h, 0.0);
    let result = c.stop_meeting(&first.id).await.unwrap().unwrap();
    assert_eq!(result.status, "needs_recovery");
    assert_eq!(result.finalization_status.as_deref(), Some("failed"));
    assert!(result.segments.is_empty());
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, first.id);
    let recovered = c.resolve_recoverable_meeting(&first.id, "recover").unwrap();
    assert_eq!(
        recovered.detail.unwrap().segments[0].text,
        "Recovered with local speech"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn end_progress_survives_reopening_and_duplicate_end_does_not_release_speech() {
    let (c, h) = app();
    set(&c, json!({"meeting_end_redecode": true}));
    let (decoding, started) = tokio::sync::oneshot::channel();
    let (resume, waiting) = std::sync::mpsc::channel();
    let gate = std::sync::Mutex::new(Some((decoding, waiting)));
    h.speech.push_response(Ok(heard("Live transcript")));
    h.speech.set_responder(move |_, _| {
        if let Some((decoding, waiting)) = gate.lock().unwrap().take() {
            decoding.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        Ok(heard("Final transcript"))
    });
    let first = c.start_meeting("Ending".into(), false).await.unwrap();
    speak(&h, 0.0);
    let ctrl = c.clone();
    let id = first.id.clone();
    let end = tokio::spawn(async move { ctrl.stop_meeting(&id).await.unwrap().unwrap() });
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .unwrap()
        .unwrap();
    let reopened = c.get_meeting_detail(&first.id).unwrap().unwrap();
    assert_eq!(reopened.status, "processing");
    assert!(!reopened.background_available);
    let steps = reopened.finalization.unwrap().steps;
    assert!(
        steps
            .iter()
            .any(|s| s.key == "redecode" && s.status == "running")
    );
    assert!(h.emitter.events().iter().any(|(event, payload)| {
        event == "meeting:progress"
            && payload["finalization"]["detail"]
                .as_str()
                .is_some_and(|d| d.contains("window 1/1"))
    }));
    let duplicate = c.stop_meeting(&first.id).await.unwrap().unwrap();
    assert_eq!(duplicate.status, "processing");
    assert!(c.delete_meeting(&first.id).is_err());
    assert!(
        !c.rerun_meeting_step(&first.id, "retranscribe")
            .await
            .unwrap()
            .ok
    );
    assert!(c.start_meeting("Too early".into(), false).await.is_err());
    resume.send(()).unwrap();
    let done = end.await.unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(done.segments[0].text, "Final transcript");
    assert_eq!(
        done.finalization.unwrap().steps,
        c.get_meeting_detail(&first.id)
            .unwrap()
            .unwrap()
            .finalization
            .unwrap()
            .steps
    );
    let ready = h
        .emitter
        .events()
        .into_iter()
        .filter(|(event, payload)| {
            event == "meeting:updated" && payload["backgroundAvailable"] == true
        })
        .count();
    assert_eq!(ready, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_words_and_late_mic_arrive_once_with_times_even_during_drain() {
    let (c, h) = app();
    let first = c.start_meeting("Commit order".into(), false).await.unwrap();
    h.speech.push_response(Ok(heard("Later system audio")));
    h.speech.push_response(Ok(heard("Earlier microphone")));
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Others,
        samples_16k: vec![0.2; 48_000],
        start_s: 5.,
        end_s: 8.,
    }));
    // The last half-second is drained only at End and sorts before the
    // first commit in the chronological transcript.
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.2; 8_000],
        start_s: 1.,
        end_s: 1.5,
    }));
    c.stop_meeting(&first.id).await.unwrap();
    let (events, _) = c.event_bus().since(0, None);
    let lines: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == "meeting.segments" && e.data["meeting_id"] == first.id)
        .flat_map(|e| e.data["segments"].as_array().unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["text"], "Later system audio");
    assert_eq!(lines[0]["start_s"], 5.0);
    assert_eq!(lines[1]["text"], "Earlier microphone");
    assert_eq!(lines[1]["speaker"], "p_me");
    assert_eq!(lines[1]["start_s"], 1.0);
    assert_ne!(lines[0]["segment_id"], lines[1]["segment_id"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn optional_coverage_check_matches_python_for_short_transcripts_and_retries() {
    let (c, h) = app();
    set(
        &c,
        json!({"meeting_end_redecode": true, "meeting_redecode_coverage_guard": true}),
    );
    h.speech.push_response(Ok(heard("one two three four five")));
    h.speech.push_response(Ok(heard("one two")));
    let meeting = c
        .start_meeting("Word coverage".into(), false)
        .await
        .unwrap();
    speak(&h, 0.);
    let end = c.stop_meeting(&meeting.id).await.unwrap().unwrap();
    assert_eq!(end.finalization_status.as_deref(), Some("incomplete"));
    assert_eq!(end.segments[0].text, "one two three four five");
    let steps = end.finalization.unwrap().steps;
    let step = steps.iter().find(|s| s.key == "redecode").unwrap();
    assert_eq!(step.status, "failed");
    assert!(
        step.detail.contains("2 words versus 5") && step.detail.contains("80%"),
        "{step:?}"
    );

    h.speech.push_response(Ok(heard("one two three")));
    let short = c
        .rerun_meeting_step(&meeting.id, "retranscribe")
        .await
        .unwrap();
    assert!(
        !short.ok && short.message.contains("3 words versus 5"),
        "{short:?}"
    );
    assert_eq!(
        short.detail.unwrap().segments[0].text,
        "one two three four five"
    );

    h.speech.push_response(Ok(heard("one two three four")));
    let exact = c
        .rerun_meeting_step(&meeting.id, "retranscribe")
        .await
        .unwrap();
    assert!(exact.ok);
    let saved = exact.detail.unwrap();
    assert_eq!(saved.segments[0].text, "one two three four");
    assert_eq!(saved.finalization_status.as_deref(), Some("complete"));

    set(&c, json!({"meeting_redecode_coverage_guard": false}));
    h.speech.push_response(Ok(heard("one two")));
    let allowed = c
        .rerun_meeting_step(&meeting.id, "retranscribe")
        .await
        .unwrap();
    assert!(allowed.ok);
    assert_eq!(allowed.detail.unwrap().segments[0].text, "one two");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires local CPU ONNX Runtime and WeSpeaker fixtures"]
async fn desktop_discovers_speaker_install_and_obeys_off_on_live_and_saved_audio() {
    use ow_core::catalog::component_id::ONNXRUNTIME_CPU;
    use ow_platform::speaker::MODEL_FILENAME;

    let (c, h) = app();
    let paths = c.paths();
    let lib = paths.runtimes_dir.join(ONNXRUNTIME_CPU).join("lib");
    let models = paths.models_dir.join("speaker-id");
    assert!(lib.starts_with(h._temp.path()) && models.starts_with(h._temp.path()));
    assert!(!c.speaker_setup().runtime_ready);
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    let name = format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    std::fs::copy(
        std::env::var_os("OPENWHISPER_TEST_ORT_LIB").unwrap(),
        lib.join(name),
    )
    .unwrap();
    std::fs::copy(
        std::env::var_os("OPENWHISPER_TEST_WESPEAKER_ONNX").unwrap(),
        models.join(MODEL_FILENAME),
    )
    .unwrap();
    let status = c.speaker_setup();
    assert!(
        status.runtime_ready && status.model_ready && status.blocked.is_none(),
        "{status:?}"
    );
    assert_eq!(status.download_bytes, 0);
    for (mode, expected) in [("local", "done"), ("off", "skipped")] {
        set(
            &c,
            json!({"meeting_end_redecode": true, "meeting_speaker_id_backend": mode}),
        );
        let meeting = c.start_meeting(mode.into(), false).await.unwrap();
        h.speech.push_response(Ok(heard("Hello from live audio")));
        h.speech.push_response(Ok(heard("Hello from saved audio")));
        assert!(
            h.meeting_audio.push_frame(AudioFrame {
                channel: AudioChannel::Others,
                samples_16k: (0..48_000)
                    .map(|i| 0.15 * (i as f32 * 0.13).sin())
                    .collect(),
                start_s: 0.,
                end_s: 3.,
            })
        );
        let done = c.stop_meeting(&meeting.id).await.unwrap();
        let steps = done.unwrap().finalization.unwrap().steps;
        assert!(
            steps
                .iter()
                .any(|s| s.key == "speaker_id" && s.status == expected),
            "{steps:?}"
        );
        let saved = c.get_meeting_detail(&meeting.id).unwrap().unwrap();
        assert_eq!(saved.segments[0].text, "Hello from saved audio");
        assert_eq!(
            saved.segments[0].speaker == "Speaker 1",
            mode == "local",
            "{:?}",
            saved.segments[0]
        );
        let (events, _) = c.event_bus().since(0, None);
        let live = events
            .iter()
            .find(|e| e.event_type == "meeting.segments" && e.data["meeting_id"] == meeting.id)
            .unwrap();
        assert_eq!(
            live.data["segments"][0]["speaker"] == "spk_1",
            mode == "local",
            "{:?}",
            live.data
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn dashboard_capture_controls_follow_desktop_lifecycle() {
    use openwhisper_app_lib::servers::ServerPortOverrides;
    let (app, harness) = app();
    app.servers().set_port_overrides(ServerPortOverrides {
        meeting_dashboard_port: Some(0),
        ..Default::default()
    });
    let meeting = app
        .start_meeting("Dashboard controls".into(), false)
        .await
        .unwrap();
    let links = app.open_meeting_dashboard(&meeting.id).await.unwrap();
    let url = reqwest::Url::parse(&links.host_url).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    let host = url.path().strip_prefix("/m/").unwrap();
    let base = url.origin().ascii_serialization();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    for (action, status) in [
        ("pause", "paused"),
        ("resume", "live"),
        ("end", "completed"),
    ] {
        let before = harness.emitter.events().len();
        let response = http
            .post(format!("{base}/api/meeting/{action}?token={host}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{action}");
        assert_eq!(response.json::<Value>().await.unwrap()["ok"], true);
        let events = harness.emitter.events();
        assert!(
            events[before..]
                .iter()
                .any(|(name, doc)| name == "meeting:updated"
                    && doc["meetingId"] == meeting.id
                    && doc["status"] == status),
            "missing desktop event for {action}"
        );
    }
    assert!(!app.meeting_engine().is_active());
    let archive = format!("{base}/api/meetings?token={host}");
    let saved = http
        .get(&archive)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(saved["meetings"][0]["id"], meeting.id);
    assert!(
        !http
            .get(links.guest_url)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let next = app
        .start_meeting("Next session".into(), false)
        .await
        .unwrap();
    assert_eq!(http.get(&archive).send().await.unwrap().status(), 401);
    assert_eq!(
        http.post(format!("{base}/api/meeting/end?token={host}"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        app.meeting_engine().active_meeting_id().as_deref(),
        Some(next.id.as_str())
    );
    app.stop_meeting(&next.id).await.unwrap();
    assert_eq!(http.get(&archive).send().await.unwrap().status(), 401);
    app.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn meeting_capture_warning_updates_without_audio_and_is_scoped_to_the_session() {
    let (c, h) = app();
    let live = c.start_meeting("Live inputs".into(), false).await.unwrap();
    assert!(live.capture.unwrap().mic_available);
    let normal = h.meeting_audio.health();
    let mut lost = normal.clone();
    lost.mic_active = false;
    lost.warning = lost.gap_message(true, false, false);
    h.meeting_audio.set_health(lost);
    let wait = async |message: &str| {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some((_, doc)) = h
                    .emitter
                    .events()
                    .into_iter()
                    .rev()
                    .find(|(name, _)| name == "meeting:capture")
                    && doc["capture"]["message"] == message
                {
                    assert_eq!(doc["meetingId"], live.id);
                    assert!(doc["capture"].get("mic_device").is_none());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    };
    wait("Microphone unavailable").await;
    assert!(
        !c.get_meeting_detail(&live.id)
            .unwrap()
            .unwrap()
            .capture
            .unwrap()
            .mic_available
    );
    h.meeting_audio.set_health(normal);
    wait("").await;
    c.stop_meeting(&live.id).await.unwrap();
    assert!(
        c.get_meeting_detail(&live.id)
            .unwrap()
            .unwrap()
            .capture
            .is_none()
    );
    c.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn speculative_local_captions_are_separate_from_saved_turns() {
    let (c, h) = app();
    set(&c, json!({"meeting_end_redecode":false}));
    h.speech.push_response(Ok(heard("Does this")));
    let live = c.start_meeting("Captions".into(), false).await.unwrap();
    let send = |second: usize, len: usize| {
        assert!(h.meeting_audio.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            start_s: second as f64,
            end_s: (second + len) as f64,
            samples_16k: vec![0.3; len * 16000],
        }))
    };
    let wait = async |calls: usize| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while h.speech.transcribe_calls() < calls {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("meeting speech call");
    };
    send(0, 1);
    wait(1).await;
    let caption = |text: &str| {
        h.emitter.events().iter().any(|(name, data)| {
            name == "meeting:captions"
                && data["meetingId"] == live.id
                && if text.is_empty() {
                    data["captions"] == json!([])
                } else {
                    data["captions"][0]["channel"] == "mic" && data["captions"][0]["text"] == text
                }
        })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while !caption("Does this") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        c.get_meeting_detail(&live.id)
            .unwrap()
            .unwrap()
            .segments
            .is_empty()
    );
    h.speech.push_response(Ok(heard("Does this work?")));
    send(1, 2);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !caption("") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // Failure of an optional preview cannot consume or poison the next saved turn.
    tokio::time::sleep(Duration::from_millis(150)).await;
    h.speech
        .push_response(Err(ow_engine::EngineError::Canceled));
    send(3, 1);
    wait(3).await;
    h.speech.push_response(Ok(heard("It works.")));
    send(4, 2);
    let detail = c.stop_meeting(&live.id).await.unwrap().unwrap();
    assert_eq!(h.speech.transcribe_calls(), 4);
    assert_eq!(
        detail
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["Does this work?", "It works."]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_setup_guards_capture_and_ignores_a_stale_close() {
    let mut h = common::with_input(
        vec![],
        false,
        ow_audio::FakeAudioSource::Sine {
            freq_hz: 500.,
            amplitude: 0.09,
            duration_ms: 900,
            sample_rate: 16000,
            channels: 1,
        },
        None,
    );
    let c = Arc::new(std::mem::replace(
        &mut h.controller,
        build_harness(vec![]).controller,
    ));
    set(&c, json!({"meeting_speaker_id_backend":"off"}));
    let id = c.open_meeting_setup().unwrap();
    assert!(c.open_meeting_setup().is_err());
    assert!(c.start_dictation().is_err());
    assert!(c.start_meeting("Busy".into(), false).await.is_err());
    assert!(c.start_mic_test(None).is_err());
    assert!(c.close_meeting_setup(&id, true).is_err());
    assert!(c.inspect_meeting_setup(id.clone()).await.unwrap().ready);
    let audio = c.check_meeting_audio(&id, false).unwrap();
    assert!(audio.ready());
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, event)| name == "meeting:audio-check"
                && event["id"] == id
                && event["sample"]["level"].as_f64().unwrap() > 0.)
    );
    assert_eq!(h.speech.transcribe_calls(), 0);
    assert!(c.list_meetings().unwrap().is_empty());
    assert!(c.close_meeting_setup(&id, true).is_err());
    assert!(!c.get_settings().meeting_setup_complete);
    let worker = {
        let c = c.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || c.check_meeting_audio(&id, true))
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !h.playback.finish_current() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(worker.await.unwrap().unwrap().ready());
    c.close_meeting_setup(&id, true).unwrap();
    assert!(c.get_settings().meeting_setup_complete);
    let next = c.open_meeting_setup().unwrap();
    assert!(c.close_meeting_setup(&id, true).is_err());
    c.close_meeting_setup(&id, false).unwrap();
    assert!(c.check_meeting_audio(&id, true).is_err());
    assert!(c.start_dictation().is_err());
    c.close_meeting_setup(&next, false).unwrap();
    c.start_dictation().unwrap();
    c.cancel_dictation().unwrap();
    c.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_meeting_setup_stops_the_probe_without_saving_audio_or_completion() {
    let (c, h) = app();
    let id = c.open_meeting_setup().unwrap();
    let job = {
        let id = id.clone();
        let c = c.clone();
        tokio::task::spawn_blocking(move || c.check_meeting_audio(&id, true))
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        while !h
            .emitter
            .events()
            .iter()
            .any(|(name, _)| name == "meeting:audio-check")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    c.close_meeting_setup(&id, false).unwrap();
    assert!(job.await.unwrap().is_err());
    assert!(!c.get_settings().meeting_setup_complete);
    assert!(c.list_meetings().unwrap().is_empty());
    assert_eq!(h.speech.transcribe_calls(), 0);
    let session = c.start_meeting("After cancel".into(), false).await.unwrap();
    assert!(c.open_meeting_setup().is_err());
    c.stop_meeting(&session.id).await.unwrap();
    c.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn record_without_live_transcription_keeps_audio_for_recovery() {
    let (c, h) = app();
    assert!(
        c.start_meeting_capture("AI".into(), true, true, None, true)
            .await
            .is_err()
    );
    let session = c
        .start_meeting_capture("Record only".into(), false, true, Some(false), true)
        .await
        .unwrap();
    speak(&h, 0.);
    speak(&h, 3.);
    let ended = c.stop_meeting(&session.id).await.unwrap().unwrap();
    assert_eq!(ended.status, "needs_recovery");
    assert!(ended.segments.is_empty());
    assert_eq!(h.speech.transcribe_calls(), 0);
    let recordings = c.list_recoverable_meetings().unwrap();
    assert_eq!(recordings.len(), 1);
    assert!(recordings[0].audio_bytes >= 6 * 16_000 * 2);
    c.shutdown();
}

fn register(runner: &FakeAgentRunner, id: &str) {
    runner.register_agent(InstalledAgent {
        id: id.into(),
        path: id.into(),
        version: "2.1.5".into(),
        account: "pro".into(),
        signed_in: Some(true),
        problem: String::new(),
    });
}

fn reply(runner: &FakeAgentRunner, text: &str) {
    runner.push_outcome(PassOutcome {
        ok: !text.is_empty(),
        text: text.into(),
        error: if text.is_empty() {
            "provider failure".into()
        } else {
            String::new()
        },
        usage: json!({}),
        canceled: false,
    });
}

fn with_backup(decision: ConsentDecision) -> (TestHarness, Arc<FakeAgentRunner>) {
    let h = build_harness(vec![
        ConsentDecision::Approved,
        decision,
        ConsentDecision::Approved,
    ]);
    set(
        &h.controller,
        json!({
            "meeting_agent_core":"claude_code",
            "meeting_backup_agent":"codex",
            "meeting_agent_models":{"codex":"test-mini"},
            "meeting_live_thinking":"medium",
            "meeting_final_thinking":"xhigh",
            "meeting_end_polish":false,
            "meeting_end_report":true
        }),
    );
    let runner = Arc::new(FakeAgentRunner::new());
    register(&runner, "codex");
    h.controller
        .set_installed_agent_runner(Some(runner.clone()));
    h.speech.set_responder(|_, _| Ok(heard("Ship on Friday.")));
    (h, runner)
}

async fn wait_for_meeting(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out waiting for meeting");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_backup_requires_approval_and_uses_separate_live_and_final_effort() {
    let (h, runner) = with_backup(ConsentDecision::Approved);
    let c = &h.controller;
    reply(&runner, "Live checkpoint");
    reply(&runner, "# Final notes");
    let id = c
        .start_meeting("Startup failure".into(), true)
        .await
        .unwrap()
        .id;
    speak(&h, 0.);
    wait_for_meeting(|| {
        c.meeting_engine()
            .note_taker_message(&id)
            .is_some_and(|s| s.contains("took over"))
            && !c.meetings_repo().list_segments(&id).unwrap().is_empty()
    })
    .await;
    let approvals = h.consent_gate.insights_requests();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0].destination.provider_id, "claude_code");
    assert_eq!(
        approvals[0].destination.backup.as_deref(),
        Some(&approvals[1].destination)
    );
    assert_eq!(approvals[1].purpose, ConsentPurpose::BackupAgentFailover);
    assert!(c.meeting_engine().run_live_checkpoint().await.unwrap());
    c.stop_meeting(&id).await.unwrap();
    let calls = runner.recorded_requests();
    assert_eq!(
        calls.iter().map(|r| r.effort.as_str()).collect::<Vec<_>>(),
        ["medium", "high"]
    );
    assert!(
        calls
            .iter()
            .all(|r| r.agent_id == "codex" && r.model == "test-mini")
    );
    let saved = c.meetings_repo().get(&id).unwrap().unwrap();
    assert_eq!(saved.agent_provider.as_deref(), Some("codex"));
    assert_eq!(saved.agent_model.as_deref(), Some("test-mini"));

    // A report gets its own approval for the actual note taker even after switching defaults.
    set(c, json!({"meeting_agent_models":{"codex":"changed"}}));
    reply(&runner, "# Release plan\n\nShip on Friday.");
    let report = c
        .generate_meeting_report(&id, "What did we decide?".into())
        .await
        .unwrap();
    assert_eq!(report.title, "Release plan");
    assert_eq!(report.markdown, "# Release plan\n\nShip on Friday.");
    let approvals = h.consent_gate.insights_requests();
    assert_eq!(approvals[2].purpose, ConsentPurpose::CustomReport);
    assert_eq!(approvals[2].destination, approvals[1].destination);
    let requests = runner.recorded_requests();
    let call = requests.last().unwrap();
    assert_eq!(call.agent_id, "codex");
    assert_eq!(call.model, "test-mini");
    assert!(call.user_prompt.contains("Ship on Friday."));
    assert!(call.tools.iter().any(|t| t["name"] == "read_transcript"));
    assert!(!call.tools.iter().any(|t| t["name"] == "patch_state"));
    assert!(runner.recorded_mcp_configs().last().unwrap().is_some());
    let reopened =
        ow_meeting::state::MeetingStateStore::open_from_db(c.meetings_repo().clone(), &id).unwrap();
    assert_eq!(
        reopened.snapshot().custom_reports[0].markdown,
        report.markdown
    );
    assert!(h.llm.recorded_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_backup_decline_keeps_transcribing_without_sending_to_the_backup() {
    let (h, runner) = with_backup(ConsentDecision::Declined {
        reason: "No".into(),
    });
    let c = &h.controller;
    let id = c.start_meeting("Private".into(), true).await.unwrap().id;
    wait_for_meeting(|| {
        c.meeting_engine()
            .note_taker_message(&id)
            .is_some_and(|s| s.contains("declined"))
    })
    .await;
    speak(&h, 0.);
    wait_for_meeting(|| !c.meetings_repo().list_segments(&id).unwrap().is_empty()).await;
    assert!(!c.meeting_engine().run_live_checkpoint().await.unwrap());
    assert_eq!(
        c.stop_meeting(&id).await.unwrap().unwrap().segments.len(),
        1
    );
    assert!(runner.recorded_requests().is_empty());
    assert_eq!(h.consent_gate.insights_requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_backup_follows_three_failures_and_does_not_switch_again() {
    let (h, runner) = with_backup(ConsentDecision::Approved);
    let c = &h.controller;
    register(&runner, "claude_code");
    for _ in 0..6 {
        reply(&runner, "");
    }
    let id = c.start_meeting("Errors".into(), true).await.unwrap().id;
    speak(&h, 0.);
    wait_for_meeting(|| !c.meetings_repo().list_segments(&id).unwrap().is_empty()).await;
    for expected in ["took over", "stopped"] {
        for _ in 0..3 {
            assert!(!c.meeting_engine().run_live_checkpoint().await.unwrap());
        }
        wait_for_meeting(|| {
            c.meeting_engine()
                .note_taker_message(&id)
                .is_some_and(|s| s.contains(expected))
        })
        .await;
    }
    c.stop_meeting(&id).await.unwrap();
    let calls = runner.recorded_requests();
    assert_eq!(
        calls
            .iter()
            .map(|r| r.agent_id.as_str())
            .collect::<Vec<_>>(),
        [
            "claude_code",
            "claude_code",
            "claude_code",
            "codex",
            "codex",
            "codex"
        ]
    );
    assert_eq!(h.consent_gate.insights_requests().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meeting_backup_after_opt_in_excludes_earlier_speech_from_live_and_final_passes() {
    let (h, runner) = with_backup(ConsentDecision::Approved);
    let c = &h.controller;
    h.speech
        .set_responder(|_, _| Ok(heard("Private preamble.")));
    let id = c
        .start_meeting("Late start".into(), false)
        .await
        .unwrap()
        .id;
    speak(&h, 0.);
    wait_for_meeting(|| !c.meetings_repo().list_segments(&id).unwrap().is_empty()).await;
    assert!(
        c.set_meeting_insights_enabled(&id, true)
            .await
            .unwrap()
            .enabled
    );
    wait_for_meeting(|| {
        c.meeting_engine()
            .note_taker_message(&id)
            .is_some_and(|s| s.contains("took over"))
    })
    .await;
    assert!(!c.meeting_engine().run_live_checkpoint().await.unwrap());
    h.speech
        .set_responder(|_, _| Ok(heard("Approved discussion.")));
    reply(&runner, "Live");
    reply(&runner, "Final");
    speak(&h, 3.);
    wait_for_meeting(|| c.meetings_repo().list_segments(&id).unwrap().len() == 2).await;
    assert!(c.meeting_engine().run_live_checkpoint().await.unwrap());
    c.stop_meeting(&id).await.unwrap();
    let calls = runner.recorded_requests();
    assert_eq!(calls.len(), 2);
    for req in calls {
        assert!(!req.user_prompt.contains("Private preamble."));
        assert!(req.user_prompt.contains("Approved discussion."));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_opt_in_filters_audio_still_waiting_for_transcription() {
    let (h, runner) = with_backup(ConsentDecision::Approved);
    let c = &h.controller;
    set(
        c,
        json!({
            "meeting_agent_core":"codex", "meeting_backup_agent":"",
            "meeting_end_redecode":false, "meeting_end_polish":true
        }),
    );
    h.speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "Private. Spans approval. Public.".into(),
            segments: [
                (0.0, 1.0, "Private."),
                (1.5, 2.5, "Spans approval."),
                (2.5, 3.0, "Public."),
            ]
            .into_iter()
            .map(|(start_s, end_s, text)| TranscriptSegment {
                start_s,
                end_s,
                text: text.into(),
            })
            .collect(),
            ..Default::default()
        })
    });
    let id = c
        .start_meeting("Buffered speech".into(), false)
        .await
        .unwrap()
        .id;
    let send = |start_s: f64, seconds: usize| {
        assert!(h.meeting_audio.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: vec![0.3; seconds * 16000],
            start_s,
            end_s: start_s + seconds as f64,
        }));
    };
    // Feed two seconds before approval. The preview confirms receipt while the
    // durable ASR pass waits for the third second.
    let calls_before = h.speech.transcribe_calls();
    send(20.0, 2);
    wait_for_meeting(|| h.speech.transcribe_calls() > calls_before).await;
    assert!(c.meetings_repo().list_segments(&id).unwrap().is_empty());
    assert!(
        c.set_meeting_insights_enabled(&id, true)
            .await
            .unwrap()
            .enabled
    );
    for text in ["Live", "Polish", "Final"] {
        reply(&runner, text);
    }
    send(22.0, 1);
    wait_for_meeting(|| c.meetings_repo().list_segments(&id).unwrap().len() == 3).await;
    assert!(c.meeting_engine().run_live_checkpoint().await.unwrap());
    c.stop_meeting(&id).await.unwrap();
    assert_eq!(c.meetings_repo().list_segments(&id).unwrap().len(), 3);
    let calls = runner.recorded_requests();
    assert_eq!(calls.len(), 3);
    for req in calls {
        assert!(!req.user_prompt.contains("Private."));
        assert!(!req.user_prompt.contains("Spans approval."));
        assert!(req.user_prompt.contains("Public."));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_failure_is_persisted_and_never_replaced_with_a_transcript_excerpt() {
    let (h, runner) = with_backup(ConsentDecision::Approved);
    let c = &h.controller;
    set(
        c,
        json!({"meeting_agent_core":"codex","meeting_backup_agent":""}),
    );
    let id = c.start_meeting("Report".into(), false).await.unwrap().id;
    let store = c.meeting_engine().active_store().unwrap();
    for text in ["", "   ", "# Approved report"] {
        reply(&runner, text);
        let result = c.generate_meeting_report(&id, "Summarize".into()).await;
        assert_eq!(result.is_ok(), text.starts_with('#'));
    }
    assert_eq!(
        store
            .snapshot()
            .custom_reports
            .iter()
            .map(|r| r.status.as_str())
            .collect::<Vec<_>>(),
        ["failed", "failed", "ready"]
    );
    c.stop_meeting(&id).await.unwrap();
    let reopened =
        ow_meeting::state::MeetingStateStore::open_from_db(c.meetings_repo().clone(), &id).unwrap();
    assert_eq!(
        reopened.snapshot().custom_reports[2].markdown,
        "# Approved report"
    );
    assert!(h.llm.recorded_requests().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_report_provider_cannot_fall_back_to_a_different_endpoint() {
    let h = build_harness(vec![ConsentDecision::Approved]);
    let c = &h.controller;
    c.set_api_key("openai", "mock-key-1234567890").unwrap();
    let id = c.start_meeting("Local".into(), false).await.unwrap().id;
    c.stop_meeting(&id).await.unwrap();
    for (provider, allowed) in [("unknown", false), ("local-llm", true)] {
        c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
            meeting_llm_provider: Some(provider.into()),
            ..Default::default()
        })
        .unwrap();
        h.llm.push_text_reply("# Local reply");
        let result = c.generate_meeting_report(&id, "Summary".into()).await;
        assert_eq!(result.is_ok(), allowed, "{result:?}");
        assert_eq!(h.llm.recorded_requests().len(), usize::from(allowed));
    }
    assert_eq!(h.consent_gate.insights_requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_meeting_report_is_queued_once_and_can_be_completed_after_reopening() {
    let (c, h) = app();
    let meeting = c
        .start_meeting_session("External".into(), false, false, Some(true))
        .await
        .unwrap();
    let request = json!({"request_text":"Confirm dates"});
    let started = tool(&c, "request_meeting_custom_report", request.clone()).unwrap();
    assert_eq!(started["status"], "running");
    let id = started["report_id"].as_str().unwrap();
    assert!(tool(&c, "request_meeting_custom_report", request).is_err());
    wait_for_meeting(|| {
        h.emitter.events().iter().any(|(_, e)| {
            e["type"] == "meeting.custom_report_requested"
                && e["data"]["report_id"] == id
                && e["data"]["request"] == "Confirm dates"
        })
    })
    .await;
    c.stop_meeting(&meeting.id).await.unwrap();
    let state = tool(
        &c,
        "get_meeting_intelligence_context",
        json!({"meeting_id":meeting.id}),
    )
    .unwrap();
    assert_eq!(state["dashboard"]["custom_reports"][0]["status"], "running");
    let submit =
        json!({"meeting_id":meeting.id,"report_id":id,"markdown":"# Next steps\n\nFriday"});
    let response = tool(&c, "submit_meeting_custom_report", submit.clone()).unwrap();
    assert_eq!(response["report"]["title"], "Next steps");
    assert_eq!(response["report"]["status"], "ready");
    assert!(tool(&c, "submit_meeting_custom_report", submit).is_err());
    let state = tool(
        &c,
        "get_meeting_intelligence_context",
        json!({"meeting_id":meeting.id}),
    )
    .unwrap();
    assert_eq!(
        state["dashboard"]["custom_reports"][0]["markdown"],
        "# Next steps\n\nFriday"
    );
    assert!(h.llm.recorded_requests().is_empty());
    assert!(h.consent_gate.insights_requests().is_empty());
}
