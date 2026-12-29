//! Compare the Stats dialog's complete time series with the live Python implementation.
use std::process::Command;

use chrono::{Days, TimeZone, Utc};
use ow_db::{Database, StatRecordInput, StatsRepository, usage};
use serde_json::Value;

#[test]
#[ignore = "requires the Python reference checkout and its dependencies"]
fn python_and_rust_usage_agree_across_all_periods() {
    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("fixture.sqlite");
    let db = Database::open(&path).unwrap();
    let stats = StatsRepository::new(db.clone());
    let now = Utc.with_ymd_and_hms(2026, 1, 3, 23, 59, 0).unwrap();
    for (days, kind, target, words) in [
        (390, "dictation", "", 74),
        (31, "dictation", "", 61),
        (7, "dictation", "", 42),
        (6, "dictation", "", 11),
        (5, "meeting", "", 0),
        (4, "walkthrough", "", 0),
        (4, "file", "", 0),
        (3, "command", "", 0),
        (2, "transform", "", 0),
        (2, "action", "Slack", 0),
        (1, "action", "Text", 0),
        (1, "action", "mail", 0),
        (1, "action", "Add", 0),
        (0, "action", "Text", 0),
        (0, "dictation", "", 13),
    ] {
        let named = days == 0 && words > 0;
        stats
            .record(StatRecordInput {
                recorded_at: Some(now - Days::new(days)),
                entry_kind: kind.into(),
                word_count: words,
                final_word_count: 34,
                duration_ms: if days == 6 { 750 } else { 4700 },
                words_edited: 2,
                target: (!target.is_empty()).then(|| target.into()),
                app_name: named.then(|| "Writer".into()),
                app_category: named.then(|| "document".into()),
                language: named.then(|| "en".into()),
                cleanup_level: named.then(|| "light".into()),
                snippets_used: if named { 2 } else { 0 },
                snippet_words: if named { 15 } else { 0 },
                corrections: i64::from(named),
                shots: if kind == "walkthrough" { 5 } else { 0 },
                ..Default::default()
            })
            .unwrap();
    }
    let actual = usage::summary_on(&db, &[], now.date_naive(), &Utc).unwrap();
    compare_with_python(PEER, profile.path(), &path, now.date_naive(), actual);
}

fn compare_with_python(
    script: &str,
    profile: &std::path::Path,
    path: &std::path::Path,
    today: chrono::NaiveDate,
    actual: impl serde::Serialize,
) {
    let output = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"))
        .current_dir(std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"))
        .env("OPENWHISPER_DATA_DIR", profile)
        .args(["-B", "-c", script])
        .arg(path)
        .arg(today.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Value = serde_json::from_slice(&output.stdout).unwrap();
    let rust = serde_json::to_value(actual).unwrap();
    assert_eq!(expected["periods"].as_array().unwrap().len(), 3);
    for (key, value) in expected.as_object().unwrap() {
        if key == "periods" {
            assert_eq!(rust[key].as_array().unwrap().len(), 3);
            for (i, period) in value.as_array().unwrap().iter().enumerate() {
                for (field, expected) in period.as_object().unwrap() {
                    assert_eq!(&rust[key][i][field], expected, "period {i} {field}");
                }
            }
        } else {
            assert_eq!(&rust[key], value, "{key}");
        }
    }
}

// Replace just the SQLAlchemy storage layer. Python computes the totals, grid,
// feature rows, trends and saved time independently on the same inputs.
const PEER: &str = r#"
import dataclasses, json, sqlite3, sys
from datetime import date, datetime, timezone
from services.storage import dictation_stats as s

db = sqlite3.connect(sys.argv[1])
rows = [
    s._Row(datetime.fromisoformat(moment), *fields)
    for moment, *fields in db.execute("""
        SELECT recorded_at, entry_kind, app_name, word_count, words_edited,
               duration_ms / 1000.0, final_word_count, coalesce(app_category, ''),
               coalesce(cleanup_level, ''), coalesce(language, ''), coalesce(target, ''),
               snippets_used, snippet_words, corrections, shots
        FROM dictation_stats WHERE entry_kind != 'marker'""")
]
s._ensure_backfilled = lambda: None
s.count_features = lambda: None
s._rows = lambda tz: rows
summary = s.load_summary(date.fromisoformat(sys.argv[2]), timezone.utc)
result = dataclasses.asdict(summary)
for period, original in zip(result['periods'], summary.periods):
    # The webview derives these margins from grid, which is compared in full.
    del period['weekdays'], period['hours']
    period['minutes_saved'] = original.minutes_saved
print(json.dumps(result, default=str))
"#;

#[test]
#[ignore = "requires the Python reference checkout and its dependencies"]
fn python_and_rust_host_usage_agree_across_services_and_periods() {
    use ow_db::host_stats::{HostStatsRepository, Names, NewHostStat, SERVICES};

    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("host.sqlite");
    let repo = HostStatsRepository::new(Database::open(&path).unwrap());
    let now = Utc.with_ymd_and_hms(2026, 1, 3, 8, 0, 0).unwrap();
    for (i, service) in SERVICES.into_iter().enumerate() {
        for (days, client, success) in [
            (0, "Laptop", true),
            (7, "Tablet", true),
            (31, "Laptop", true),
            (1, "Tablet", false),
        ] {
            repo.record(&NewHostStat {
                at: Some(now - Days::new(days)),
                kind: service.to_owned(),
                device_id: client.to_lowercase(),
                device_name: client.to_owned(),
                words: i as u64 + 5,
                audio_seconds: 12.5,
                host_seconds: 0.5,
                engine_label: if i % 2 == 0 { "Local" } else { "CPU" }.into(),
                language: if i % 2 == 0 { "en" } else { "de" }.into(),
                success,
            })
            .unwrap();
        }
    }
    let actual = repo
        .summary_on(Names::Real, &Default::default(), now.date_naive(), &Utc)
        .unwrap();
    compare_with_python(HOST_PEER, profile.path(), &path, now.date_naive(), actual);
}

const HOST_PEER: &str = r#"
import dataclasses, json, sqlite3, sys
from datetime import date, datetime, timezone
from services.storage import host_stats as s

db = sqlite3.connect(sys.argv[1])
rows = [
    s._Row(datetime.fromisoformat(moment), *fields, bool(success))
    for moment, *fields, success in db.execute("""
        SELECT timestamp, kind, device_id, device_name, words, audio_seconds, host_seconds,
               engine_label, language, success FROM host_work""")
]
s._ensure_backfilled = lambda: None
s._rows = lambda tz, **kwargs: rows
summary = s.load_summary(date.fromisoformat(sys.argv[2]), timezone.utc)
print(json.dumps(dataclasses.asdict(summary), default=lambda d: d.isoformat().replace('+00:00', 'Z')))
"#;
