//! ST-04. Meeting totals are independent of retaining a session and its transcript.
use chrono::{DateTime, Duration, TimeZone, Utc};
use ow_db::{
    Database, MeetingUpdate, MeetingsRepository, NewMeeting, NewMeetingSegment, StatRecordInput,
    StatsFilter, StatsRepository,
    usage::{FeatureStats, summary_on},
};

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 6, 2, 12, 0, 0).unwrap()
}

fn meeting(db: &Database, id: &str, status: &str, end: DateTime<Utc>) {
    let repo = MeetingsRepository::new(db.clone());
    repo.create(NewMeeting {
        id: Some(id.into()),
        started_at: Some(start()),
        ..Default::default()
    })
    .unwrap();
    for (seq, text) in ["one two", "三四五", "..."].into_iter().enumerate() {
        repo.add_segment(NewMeetingSegment {
            meeting_id: id.into(),
            text: text.into(),
            seq: seq as i64,
            ..Default::default()
        })
        .unwrap();
    }
    repo.update(
        id,
        MeetingUpdate {
            status: Some(status.into()),
            ended_at: Some(Some(end)),
            paused_total_ms: Some(12_500),
            ..Default::default()
        },
    )
    .unwrap();
}

fn totals(db: &Database) -> FeatureStats {
    let usage = summary_on(db, &[], start().date_naive(), &Utc).unwrap();
    assert_eq!(usage.words_all_time, 0);
    assert_eq!(usage.day_streak, 0);
    assert!(!usage.dictated_today);
    usage
        .periods
        .into_iter()
        .find(|period| period.days.is_none())
        .unwrap()
        .features
        .into_iter()
        .find(|feature| feature.key == "meetings")
        .unwrap()
}

#[test]
fn deleting_before_opening_stats_keeps_the_meeting_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.sqlite");
    let db = Database::open(&path).unwrap();
    meeting(&db, "gone", "ended", start() + Duration::seconds(60));
    let repo = MeetingsRepository::new(db.clone());
    assert!(repo.delete("gone").unwrap());
    assert!(!repo.delete("gone").unwrap());
    assert!(repo.list_segments("gone").unwrap().is_empty());
    db.close().unwrap();

    let db = Database::open(&path).unwrap();
    let records = StatsRepository::new(db.clone())
        .list(&StatsFilter::default())
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].entry_id.as_deref(), Some("gone"));
    assert_eq!(records[0].entry_kind, "meeting");
    assert_eq!(records[0].recorded_at, start());
    assert_eq!(records[0].word_count, 0);
    let stats = totals(&db);
    assert_eq!((stats.count, stats.words, stats.seconds), (1, 5, 47.5));
    assert_eq!(totals(&db), stats);
}

#[test]
fn previously_counted_and_imported_meetings_are_not_counted_twice() {
    let db = Database::in_memory().unwrap();
    for id in ["counted", "finished", "brief"] {
        let seconds = if id == "brief" { 5 } else { 60 };
        meeting(&db, id, "completed", start() + Duration::seconds(seconds));
    }
    let stats = StatsRepository::new(db.clone());
    stats
        .record(StatRecordInput {
            entry_id: Some("counted".into()),
            entry_kind: "meeting".into(),
            recorded_at: Some(start()),
            final_word_count: 300,
            duration_ms: 90_000,
            ..Default::default()
        })
        .unwrap();
    let before = totals(&db);
    assert_eq!(
        (before.count, before.words, before.seconds),
        (3, 310, 137.5)
    );
    let repo = MeetingsRepository::new(db.clone());
    let segment = repo.list_segments("finished").unwrap().remove(0);
    repo.update_segment_text(&segment.id, "more words after the meeting")
        .unwrap();
    assert_eq!(totals(&db), before);
    assert!(repo.delete("finished").unwrap());
    assert_eq!(totals(&db), before);
    assert_eq!(stats.list(&StatsFilter::default()).unwrap().len(), 3);
}

#[test]
fn ignores_in_progress_and_remote_meetings_including_legacy_origin_columns() {
    let db = Database::in_memory().unwrap();
    let repo = MeetingsRepository::new(db.clone());
    for status in ["active", "paused", "ending", "remote", "legacy", "invalid"] {
        meeting(&db, status, status, start() + Duration::minutes(1));
    }
    db.with_tx(|tx| {
        tx.execute_batch(
            r#"
            ALTER TABLE meetings ADD COLUMN origin_device_id TEXT;
            UPDATE meetings SET origin_device_id='peer' WHERE id='legacy';
            UPDATE meetings SET metadata_json='{"origin_device_id":"peer"}' WHERE id='remote';
            UPDATE meetings SET ended_at='invalid' WHERE id='invalid';
        "#,
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(totals(&db).count, 0);
    for id in ["active", "paused", "remote", "legacy", "invalid"] {
        assert!(repo.delete(id).unwrap());
    }
    assert_eq!(totals(&db).count, 0);
    repo.end_meeting("ending", Some(start() + Duration::minutes(1)))
        .unwrap();
    assert_eq!(totals(&db).count, 1);
}

#[test]
fn reset_excludes_old_completions_even_on_delete_but_allows_an_in_progress_meeting_to_finish() {
    let db = Database::in_memory().unwrap();
    let end = start() + Duration::minutes(2);
    meeting(&db, "old", "ended", end);
    meeting(&db, "ongoing", "ending", end);
    assert_eq!(totals(&db).count, 1);
    let stats = StatsRepository::new(db.clone());
    assert_eq!(stats.reset().unwrap(), 1);
    // Put the marker exactly on a completion boundary with an explicit
    // offset, as a migrated Python profile can contain.
    db.with_tx(|tx| {
        tx.execute(
            "UPDATE dictation_stats SET recorded_at='2025-06-02T14:02:00+02:00'
                    WHERE entry_kind='marker' AND target='features'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    let repo = MeetingsRepository::new(db.clone());
    assert_eq!(totals(&db).count, 0);
    assert!(repo.delete("old").unwrap());
    assert!(stats.list(&StatsFilter::default()).unwrap().is_empty());
    repo.end_meeting("ongoing", Some(end + Duration::seconds(1)))
        .unwrap();
    let after = totals(&db);
    assert_eq!((after.count, after.words, after.seconds), (1, 5, 108.5));
    assert_eq!(stats.reset().unwrap(), 1);
    assert!(repo.delete("ongoing").unwrap());
    assert_eq!(totals(&db).count, 0);
}
