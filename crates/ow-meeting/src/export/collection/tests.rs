use std::fs;
use std::io::Read;

use chrono::{DateTime, Utc};
use ow_db::{Database, NewMeeting, NewMeetingSegment};
use tempfile::tempdir;

use super::*;

const START: &str = "2025-07-14T12:15:00Z";
const TITLE: &str = "../Revisión  中文:   A/B *";

fn repository() -> Arc<MeetingsRepository> {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    for (id, status) in [
        ("first", "ended"),
        ("second", "failed"),
        ("live", "active"),
        ("paused", "paused"),
        ("ending", "ending"),
        ("remote", "completed"),
    ] {
        repo.create(NewMeeting {
            id: Some(id.into()),
            title: TITLE.into(),
            status: Some(status.into()),
            started_at: Some(START.parse::<DateTime<Utc>>().unwrap()),
            notes: format!("Notes for {id}"),
            metadata_json: Some(if id == "remote" {
                r#"{"origin_device_id":"phone"}"#.into()
            } else {
                r#"{"private":"private metadata"}"#.into()
            }),
            ..Default::default()
        })
        .unwrap();
        repo.add_segment(NewMeetingSegment {
            meeting_id: id.into(),
            seq: 1,
            end_ms: 3000,
            text: format!("Transcript for {id}"),
            ..Default::default()
        })
        .unwrap();
    }
    repo
}

fn options(format: ExportFormat, mode: CollectionMode) -> CollectionOptions {
    CollectionOptions {
        mode,
        format,
        include_transcript: false,
        include_intelligence: true,
    }
}

fn job(ids: &[&str]) -> ExportJob {
    Arc::new(ExportJobs::default())
        .begin(
            "export".into(),
            ids.iter().copied().map(String::from).collect(),
        )
        .unwrap()
}

#[test]
fn markdown_counts_only_finished_local_rows_and_reports_progress_for_every_request() {
    let repo = repository();
    let folder = tempdir().unwrap();
    let path = folder.path().join("meetings.md");
    let ids = [
        "second", "deleted", "live", "paused", "ending", "remote", "first",
    ];
    let mut progress = Vec::new();
    let mut opts = options(ExportFormat::Markdown, CollectionMode::Combined);
    let report = job(&ids)
        .run(&repo, opts, &path, |event| {
            assert_eq!(event.total, ids.len());
            assert_eq!(event.done, progress.len());
            progress.push(event.title);
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(progress.len(), ids.len() + 1);
    assert_eq!(progress[0], "");
    assert_eq!(progress[1], TITLE);
    assert_eq!(progress[7], TITLE);
    assert_eq!(report.exported, 2);
    assert_eq!(report.skipped, 5);
    assert_eq!(report.path, path.display().to_string());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Past Meetings Export\n\n2 meeting(s) · exported "));
    assert_eq!(text.matches("\n\n---\n\n").count(), 2);
    assert!(text.contains("Notes for second\n\n---\n\n# "));
    assert!(text.ends_with("Notes for first\n"));
    assert!(!text.contains("Transcript for"));
    opts.include_transcript = true;
    opts.include_intelligence = false;
    job(&ids)
        .run(&repo, opts, &path, |_| true)
        .unwrap()
        .unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert!(!text.contains("Notes for"));
    assert!(text.contains("Transcript for first"));
    assert!(!text.contains("Transcript for remote"));
    assert!(!text.contains("Transcript for live"));
}

#[test]
fn text_and_json_preserve_full_transcripts_order_and_json_envelopes() {
    let repo = repository();
    let folder = tempdir().unwrap();
    let ids = ["second", "first"];
    for format in [ExportFormat::Txt, ExportFormat::Json] {
        let mut opts = options(format, CollectionMode::Combined);
        opts.include_intelligence = false;
        let path = folder.path().join(format!("export.{}", format.extension()));
        job(&ids)
            .run(&repo, opts, &path, |_| true)
            .unwrap()
            .unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(
            text.find("Transcript for second").unwrap()
                < text.find("Transcript for first").unwrap()
        );
        assert!(!text.contains("private metadata"));
        if format == ExportFormat::Json {
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json["format_version"], FORMAT_VERSION);
            assert_eq!(json["exported_at"].as_str().unwrap().len(), 19);
            assert_eq!(json["meetings"].as_array().unwrap().len(), 2);
            assert_eq!(json["meetings"][0]["format_version"], FORMAT_VERSION);
            assert_eq!(json["meetings"][0]["meeting"]["id"], "second");
            assert_eq!(json["meetings"][1]["meeting"]["notes"], "Notes for first");
        } else {
            assert!(text.contains(&format!("\n\n{}\n\n", "=".repeat(60))));
            assert!(!text.contains("Notes for"));
        }
    }
}

#[test]
fn separate_files_use_local_dates_safe_unicode_stems_and_never_clobber() {
    assert_eq!(file_stem("", "../.."), "unknown_date");
    assert_eq!(
        file_stem("2025-06-12T09:10:11", TITLE),
        "20250612_091011_Revisión-中文-AB"
    );
    assert_eq!(
        file_stem("bad", &"猫".repeat(80)),
        format!("unknown_date_{}", "猫".repeat(60))
    );
    let repo = repository();
    let folder = tempdir().unwrap();
    let stem = file_stem(START, TITLE);
    let existing = folder.path().join(format!("{stem}.markdown"));
    fs::write(&existing, "keep").unwrap();
    let opts = options(ExportFormat::Markdown, CollectionMode::Separate);
    let result = job(&["first", "second"])
        .run(&repo, opts, folder.path(), |_| true)
        .unwrap()
        .unwrap();
    assert_eq!(result.exported, 2);
    assert_eq!(fs::read_to_string(existing).unwrap(), "keep");
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    for (suffix, id) in [(2, "first"), (3, "second")] {
        let path = folder.path().join(format!("{stem}-{suffix}.markdown"));
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains(&format!("Notes for {id}")));
        assert!(!text.contains("Transcript for"));
    }
}

#[test]
fn zip_keeps_selected_order_and_safe_member_names() {
    let repo = repository();
    let folder = tempdir().unwrap();
    let path = folder.path().join("collection.zip");
    let opts = options(ExportFormat::Markdown, CollectionMode::Zip);
    job(&["second", "first"])
        .run(&repo, opts, &path, |_| true)
        .unwrap()
        .unwrap();
    let mut archive = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
    assert_eq!(archive.len(), 2);
    for (i, id) in ["second", "first"].into_iter().enumerate() {
        let mut entry = archive.by_index(i).unwrap();
        assert!(entry.name().ends_with(".md"));
        assert_eq!(entry.enclosed_name().unwrap().components().count(), 1);
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        assert!(text.contains(&format!("Notes for {id}")));
        assert!(!text.contains("Transcript for"));
    }
}

#[test]
fn scoped_cancel_or_receiver_loss_preserves_existing_files_and_cleans_drafts() {
    let repo = repository();
    let folder = tempdir().unwrap();
    let existing = folder.path().join("old.json");
    fs::write(&existing, "preserve").unwrap();
    let jobs = Arc::new(ExportJobs::default());
    let other = jobs.begin("other".into(), vec!["first".into()]).unwrap();
    for mode in [
        CollectionMode::Combined,
        CollectionMode::Separate,
        CollectionMode::Zip,
    ] {
        let opts = options(ExportFormat::Json, mode);
        let path = match mode {
            CollectionMode::Combined => existing.clone(),
            CollectionMode::Separate => folder.path().to_owned(),
            CollectionMode::Zip => folder.path().join("old.zip"),
        };
        let running = jobs
            .begin("bulk".into(), vec!["first".into(), "second".into()])
            .unwrap();
        assert!(jobs.begin("bulk".into(), vec!["first".into()]).is_err());
        let result = running
            .run(&repo, opts, &path, |event| {
                if event.done == event.total {
                    jobs.cancel("bulk");
                }
                true
            })
            .unwrap();
        assert!(result.is_none());
        assert!(!other.canceled());
        let lost = job(&["first"])
            .run(&repo, opts, &path, |event| event.done == 0)
            .unwrap();
        assert!(lost.is_none());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "preserve");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}

#[test]
fn invalid_selection_suffix_or_disappeared_rows_never_replace_a_file() {
    let jobs = Arc::new(ExportJobs::default());
    assert!(jobs.begin("bulk".into(), vec![]).is_err());
    assert!(
        jobs.begin("bulk".into(), vec!["first".into(), "first".into()])
            .is_err()
    );
    let repo = repository();
    let folder = tempdir().unwrap();
    let path = folder.path().join("old.md");
    fs::write(&path, "preserve").unwrap();
    let mut opts = options(ExportFormat::Json, CollectionMode::Combined);
    assert!(job(&["first"]).run(&repo, opts, &path, |_| true).is_err());
    opts.format = ExportFormat::Markdown;
    assert!(
        job(&["missing", "remote", "live"])
            .run(&repo, opts, &path, |_| true)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "preserve");
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}
