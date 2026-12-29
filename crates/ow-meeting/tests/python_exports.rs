//! Exercise the installed Python renderers and Rust export jobs on equivalent saved meetings.
use std::{fs, process::Command, sync::Arc};

use chrono::{TimeZone, Utc};
use ow_db::{Database, MeetingsRepository, NewMeeting, NewMeetingSegment};
use ow_meeting::export::{
    ExportFormat,
    collection::{CollectionMode, CollectionOptions, ExportJobs},
};
use ow_meeting::state::MeetingState;
use serde_json::{Value, json};

#[test]
#[ignore = "requires the Python reference checkout and its dependencies"]
fn python_meeting_report_survives_an_edit_in_rust() {
    use ow_meeting::state::reader::{ReaderEdit, ReaderSpeaker, save};

    let profile = tempfile::tempdir().unwrap();
    let source = std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE");
    let python = std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON");
    let snapshot = profile.path().join("meeting.json");
    let run = |script: &str| {
        let output = Command::new(&python)
            .current_dir(&source)
            .env("OPENWHISPER_DATA_DIR", profile.path())
            .args(["-B", "-c", script])
            .arg(&snapshot)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(r#"
import json, sys
from pathlib import Path
from meeting.state.schema import MeetingState, Participant, CardItem, CustomReport
s = MeetingState("meeting-legacy", title="Budget", status="ended")
s.topic.current = "Hiring plan"
s.intent.text = "Look for timing changes"
s.rolling_summary = "Check headcount"
s.participants["p-guest"] = Participant("p-guest","Sam")
s.participants["p-host"] = Participant("p-host","Rowan",kind="me")
s.cards["decisions"].append(CardItem("d1", "decisions", "Approve two jobs"))
s.cards["user_notes"].append(CardItem("n1", "user_notes", "Follow up on Monday", data={"start_s":125}))
s.custom_reports.append(CustomReport("r1","List priorities",status="ready",markdown="Open hiring first"))
Path(sys.argv[1]).write_text(json.dumps(s.to_dict()), encoding="utf8")
"#);
    let repo = MeetingsRepository::new(Database::in_memory().unwrap());
    let original = fs::read_to_string(&snapshot).unwrap();
    let row = repo
        .create(NewMeeting {
            id: Some("meeting-legacy".into()),
            title: "Budget".into(),
            status: Some("ended".into()),
            state_json: Some(original.clone()),
            ..Default::default()
        })
        .unwrap();
    let before: Value = serde_json::from_str(&original).unwrap();
    let check = |meeting: &ow_db::Meeting| {
        let report = ow_meeting::export::reader_report(meeting).expect("read Python report");
        assert_eq!(report.brief, "Look for timing changes");
        for marker in [
            "Hiring plan",
            "Check headcount",
            "Approve two jobs",
            "Follow up on Monday",
            "Open hiring first",
        ] {
            assert!(
                report.markdown.contains(marker),
                "missing {marker} in {}",
                report.markdown
            );
        }
        let (_, captured) = ow_meeting::state::saved_notes(meeting);
        assert!(captured.contains("Follow up on Monday"));
    };
    check(&row);
    save(
        &repo,
        &row,
        &ReaderEdit {
            revision: row.updated_at.to_rfc3339(),
            speakers: vec![ReaderSpeaker {
                key: Some("p-guest".into()),
                name: "Sam Lee".into(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let edited = repo.get(&row.id).unwrap().unwrap();
    check(&edited);
    let raw = edited.state_json.unwrap();
    let after: Value = serde_json::from_str(&raw).unwrap();
    for key in [
        "intent",
        "topic",
        "custom_reports",
        "cards",
        "capture",
        "speech",
    ] {
        assert_eq!(after[key], before[key]);
    }
    assert_eq!(
        after["participants"]["p-host"],
        before["participants"]["p-host"]
    );
    fs::write(&snapshot, raw).unwrap();
    run(r#"
import json, sys
from pathlib import Path
from meeting.state.schema import MeetingState
s = MeetingState.from_dict(json.loads(Path(sys.argv[1]).read_bytes()))
assert s.participants["p-guest"].display_name == "Sam Lee"
assert s.participants["p-guest"].name_source == "human"
assert s.participants["p-host"].display_name == "Rowan"
assert s.cards["decisions"][0].text == "Approve two jobs"
assert s.intent.text == "Look for timing changes"
assert s.custom_reports[0].markdown == "Open hiring first"
"#);
}

#[test]
#[ignore = "requires the Python reference checkout and its dependencies"]
fn python_and_rust_export_the_same_meeting_collection() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let started = Utc.with_ymd_and_hms(2026, 2, 1, 0, 30, 0).unwrap();
    let title = "Project review – café";
    let mut fixture = Vec::new();
    let ids = vec!["first".to_owned(), "second".to_owned()];
    for id in &ids {
        let mut state = MeetingState::new(id, title);
        state.rolling_summary = "Decision marker".to_owned();
        repo.create(NewMeeting {
            id: Some(id.clone()),
            title: title.into(),
            started_at: Some(started),
            status: Some("ended".into()),
            summary: state.rolling_summary.clone(),
            state_json: Some(serde_json::to_string(&state).unwrap()),
            ..Default::default()
        })
        .unwrap();
        let mut segments = Vec::new();
        if id == "first" {
            for (seq, channel, start, text) in [
                (1, "mic", 4, "Early marker"),
                (2, "loopback", 3665, "Later marker"),
            ] {
                repo.add_segment(NewMeetingSegment {
                    id: Some(format!("seg_{seq}")),
                    meeting_id: id.clone(),
                    seq,
                    channel: Some(channel.into()),
                    start_ms: start * 1000,
                    end_ms: (start + 1) * 1000,
                    text: text.into(),
                    ..Default::default()
                })
                .unwrap();
                segments.push(json!({"id":format!("seg_{seq}"),"channel":channel,
                    "start_s":start,"end_s":start+1,"text":text}));
            }
        }
        fixture.push(json!({
            "meeting":{"id":id, "title":title,"started_at":started,"status":"ended",
                "host_token":"do-not-export","guest_token":"do-not-export"},
            "state":{"title":title,"rolling_summary":state.rolling_summary},
            "segments":segments
        }));
    }
    fs::write(
        dir.path().join("fixture.json"),
        serde_json::to_vec(&fixture).unwrap(),
    )
    .unwrap();
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"))
        .env("OPENWHISPER_DATA_DIR", dir.path())
        .args([
            "-B",
            "-c",
            r#"
import json, sys
from pathlib import Path
from meeting.export.bulk import render_export_document, write_per_meeting_files
root = Path(sys.argv[1])
rows = json.loads((root / "fixture.json").read_bytes())
files = write_per_meeting_files(rows, "markdown", str(root / "python"))
print(json.dumps({
    "names": sorted(Path(path).name for path in files),
    "txt": render_export_document(rows, "txt"),
    "json": json.loads(render_export_document(rows, "json")),
    "md": [render_export_document(rows, "markdown", include_transcript=t, include_intelligence=i)
           for t in (False, True) for i in (False, True)]
}))
"#,
        ])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference: Value = serde_json::from_slice(&output.stdout).unwrap();
    let jobs = Arc::new(ExportJobs::default());
    let export = |format, mode, include_transcript, include_intelligence| {
        let options = CollectionOptions {
            format,
            mode,
            include_transcript,
            include_intelligence,
        };
        let path = dir.path().join(
            options
                .file_extension()
                .map_or("rust".to_owned(), |ext| format!("out.{ext}")),
        );
        if mode == CollectionMode::Separate {
            fs::create_dir(&path).unwrap();
        }
        let job = jobs.begin("job".into(), ids.clone()).unwrap();
        let saved = job.run(&repo, options, &path, |_| true).unwrap().unwrap();
        assert_eq!((saved.exported, saved.skipped), (2, 0));
        path
    };
    let folder = export(ExportFormat::Markdown, CollectionMode::Separate, true, true);
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(json!(names), reference["names"]);
    let combined =
        |format, t, i| fs::read_to_string(export(format, CollectionMode::Combined, t, i)).unwrap();
    assert_eq!(
        combined(ExportFormat::Txt, false, false),
        reference["txt"].as_str().unwrap()
    );
    let json: Value = serde_json::from_str(&combined(ExportFormat::Json, false, false)).unwrap();
    assert_eq!(json["format_version"], reference["json"]["format_version"]);
    for i in 0..2 {
        let entry = &json["meetings"][i];
        let expected = &reference["json"]["meetings"][i];
        assert_eq!(entry["format_version"], expected["format_version"]);
        for key in ["id", "title", "status"] {
            assert_eq!(entry["meeting"][key], expected["meeting"][key]);
        }
        assert_eq!(
            entry["state"]["rolling_summary"],
            expected["state"]["rolling_summary"]
        );
        assert_eq!(
            entry["segments"].as_array().unwrap().len(),
            expected["segments"].as_array().unwrap().len()
        );
        for (j, seg) in expected["segments"].as_array().unwrap().iter().enumerate() {
            assert_eq!(entry["segments"][j]["text"], seg["text"]);
        }
        for key in [
            "host_token",
            "guest_token",
            "app_pid",
            "app_heartbeat_at",
            "state_json",
        ] {
            assert!(entry["meeting"].get(key).is_none());
        }
    }
    for i in 0..4 {
        let actual = combined(ExportFormat::Markdown, i & 2 != 0, i & 1 != 0);
        let expected = reference["md"][i].as_str().unwrap();
        for marker in [
            "# Past Meetings Export",
            "2 meeting(s)",
            "\n\n---\n\n",
            title,
            "Decision marker",
            "Early marker",
            "Later marker",
        ] {
            assert_eq!(
                actual.matches(marker).count(),
                expected.matches(marker).count(),
                "checking {marker} for {i}"
            );
        }
    }
}
