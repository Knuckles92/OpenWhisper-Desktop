//! Golden-vector parity tests for `ow-db`.
//!
//! Mirrors upstream case modules in `tools/parity/cases/`:
//! - `services.titles.py` & `services.format_utils.py` (titles, previews, FTS5 escaping)
//! - `services.dictation_stats.py` (CJK-aware word/char counting, WPM, milestones, streaks, time saved, app breakdown)
//! - `services.history_export.py` (TXT, Markdown, JSON, CSV quoting, SRT/VTT subtitle timestamps)
//! - `services.history_calendar.py` (wall-time DST conversion, source classification, milestones, streaks, month/day bucketing)
//! - `services.history_manager.py` (kind_of, entry_version, ai_text, is_local_entry, retention, use_version, LIKE search)
//! - `services.backup.py` & `services.backup_manager.py` (member paths, sanitizer, preferences, next_backup_at, auto-prune, BackupManager)
//! - `services.database.py` (fresh schema, v5/v16/v17 fixtures, idempotent re-migration, v12–v23 non-destructive upgrades)

mod common;
use common::migrate_fixture;
use std::collections::BTreeSet;
use std::fs;

use chrono::{Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use ow_core::AppIdentity;
use ow_db::backup::{
    BackupCreateOptions, BackupFrequency, BackupLockGate, BackupManager, BackupNames,
    BackupSchedule, member_parts, next_backup_at_unix, parse_backup_preferences_bytes,
    parse_backup_preferences_str, safe_member, sanitize_settings_value, scrub_json_value,
};
use ow_db::connection::Database;
use ow_db::fts::{count_chars, count_words, escape_fts5_query, preview_text, validate_title};
use ow_db::history::{
    ExportFormat, ExportOptions, HistoryFilter, HistoryRepository, NewHistoryEntry, ai_text,
    apply_version_switch, describe_retention, entry_version, export_entries, is_local_entry,
    kind_of, recordings_over_limit,
};
use ow_db::history_calendar::{
    CalendarEntryInput, CalendarIndex, CalendarItem, CalendarKind, CalendarPlace, CalendarTimezone,
    Mark, MonthKey, classify_source, entry_item, is_milestone, local_wall_time, milestone_text,
    month_distance, month_key, month_weeks, ordinal_suffix, place_label, query_bounds,
    record_place, shift_month,
};
use ow_db::meetings::{MeetingSearchOptions, MeetingsRepository};
use ow_db::personalize::{DictionaryRepository, NewDictionaryTerm};
use ow_db::stats::{
    BASELINE_TYPING_WPM, StatRecordInput, StatsFilter, StatsRepository, compute_minutes_saved,
    compute_wpm, next_milestone,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;

#[test]
fn titles_previews_and_fts5_escaping_golden_vectors() {
    // Valid title cases from tools/parity/cases/services.titles.py
    let ok_cases = [
        ("ok", "ok"),
        (" padded ", "padded"),
        ("Weekly sync — notes", "Weekly sync — notes"),
        ("nbsp\u{00a0}inside", "nbsp\u{00a0}inside"),
        ("next line\u{0085}", "next line"),
        ("next\u{0085}line", "next\u{0085}line"),
        ("zero\u{200b}width", "zero\u{200b}width"),
    ];
    for (input, expected) in ok_cases {
        assert_eq!(
            validate_title(input).unwrap_or_else(|e| panic!("expected ok for {input:?}: {e}")),
            expected
        );
    }

    // Exact 200-codepoint boundaries (ASCII, BMP accented, non-BMP emoji)
    assert_eq!(
        validate_title(&"a".repeat(200)).unwrap().chars().count(),
        200
    );
    assert!(validate_title(&"a".repeat(201)).is_err());
    assert_eq!(
        validate_title(&format!(" {} ", "a".repeat(199)))
            .unwrap()
            .chars()
            .count(),
        199
    );
    assert_eq!(
        validate_title(&"é".repeat(200)).unwrap().chars().count(),
        200
    );
    assert!(validate_title(&"é".repeat(201)).is_err());
    assert_eq!(
        validate_title(&"\u{1F600}".repeat(200))
            .unwrap()
            .chars()
            .count(),
        200
    );
    assert!(validate_title(&"\u{1F600}".repeat(201)).is_err());

    // Blank / Unicode whitespace-only / ASCII control characters rejected
    for bad in [
        "",
        "   ",
        "\u{00a0}\u{3000}",
        "tab\there",
        "line\nbreak",
        "cr\rhere",
        "del\x7f",
        "unit\x1fsep",
        "  \x01  ",
        "nul\0byte",
    ] {
        assert!(
            validate_title(bad).is_err(),
            "expected validation error for {bad:?}"
        );
    }

    // Preview truncation at 100 chars on word boundary
    assert_eq!(preview_text(""), "Empty transcript");
    assert_eq!(preview_text("   \t\n "), "Empty transcript");
    assert_eq!(preview_text("  Hello world  "), "Hello world");
    let long = "This is a long transcript that keeps going well past the hundred character preview limit so the preview is cut at a space";
    let prev = preview_text(long);
    assert!(prev.ends_with("..."));
    assert!(prev.chars().count() <= 103);
    assert!(prev.contains("limit"));
    assert!(!prev.contains("space"));
    let unbroken = "x".repeat(120);
    assert_eq!(preview_text(&unbroken), format!("{}...", "x".repeat(100)));

    // FTS5 query escaping neutralizes operators, column prefixes, quotes, and punctuation
    assert_eq!(escape_fts5_query("", false), None);
    assert_eq!(escape_fts5_query("   !!! --- () * ", true), None);
    assert_eq!(
        escape_fts5_query("hello world", false).as_deref(),
        Some("\"hello\" \"world\"")
    );
    assert_eq!(
        escape_fts5_query("hello world", true).as_deref(),
        Some("\"hello\" \"world\"*")
    );
    assert_eq!(
        escape_fts5_query("title:foo OR NOT \"bar\" NEAR(1)", false).as_deref(),
        Some("\"title:foo\" \"OR\" \"NOT\" \"\"\"bar\"\"\" \"NEAR(1)\"")
    );

    // Adversarial FTS5 queries execute cleanly without SQLite syntax errors
    let db = Database::in_memory().expect("in-memory db");
    let repo = HistoryRepository::new(db);
    repo.insert(NewHistoryEntry {
        raw_text: "Quarterly review OR notes about C++ and \"quoted\" terms".to_owned(),
        title: Some("Q4 Review".to_owned()),
        ..Default::default()
    })
    .expect("insert");

    for q in [
        "Quarterly",
        "OR",
        "NOT (review*",
        "title:Q4",
        "\"quoted\"",
        "C++",
        "***",
        "",
    ] {
        let hits = repo
            .search(q, &HistoryFilter::default(), true)
            .unwrap_or_else(|e| panic!("FTS5 query {q:?} failed: {e}"));
        if q == "Quarterly" {
            assert_eq!(hits.len(), 1);
        }
    }
}

#[test]
fn cjk_word_counts_wpm_milestones_and_streaks_golden_vectors() {
    // Golden text inputs from tools/parity/cases/services.dictation_stats.py
    let word_cases = [
        ("", 0),
        ("Hello, world.", 2),
        ("  so — anyway ...  ", 2),
        ("我喜欢你", 4),
        ("今日はgood day", 5), // 今 日 は + good + day
        ("안녕 하세요", 2),
        ("--- *** !!!", 0),
        ("don't stop_me now", 3),
        ("café naïve", 2),
        ("tab\tsep\nnewline\u{3000}ideographic", 4),
        ("カタカナ。", 4),
        ("mixed中文words", 4), // mixed + 中 + 文 + words
        ("\u{f900}\u{3400}", 2),
        ("\u{00a0}nbsp\u{00a0}", 1),
        ("12 34.5", 2),
    ];
    for (text, expected) in word_cases {
        assert_eq!(
            count_words(text),
            expected,
            "count_words mismatch for {text:?}"
        );
    }
    assert_eq!(count_chars("我喜欢你"), 4);
    assert_eq!(count_chars("😀 smile"), 7);

    // Golden milestone progression from services.dictation_stats.py
    let milestone_cases = [
        (0, 1_000),
        (999, 1_000),
        (1_000, 5_000),
        (4_999, 5_000),
        (57_224, 100_000),
        (999_999, 1_000_000),
        (1_000_000, 2_000_000),
        (2_400_000, 3_000_000),
        (3_000_000, 4_000_000),
        (-5, 1_000),
    ];
    for (words, expected) in milestone_cases {
        assert_eq!(
            next_milestone(words),
            expected,
            "next_milestone({words}) mismatch"
        );
    }

    // WPM & estimated minutes saved math
    assert_eq!(BASELINE_TYPING_WPM, 40.0);
    assert_eq!(compute_wpm(0, 5_000), 0.0);
    assert_eq!(compute_wpm(10, 0), 0.0);
    assert!((compute_wpm(120, 60_000) - 120.0).abs() < 1e-6);
    assert_eq!(compute_minutes_saved(1200, 40.0), 0.0);
    assert_eq!(compute_minutes_saved(1200, 30.0), 0.0);
    // 1200/40 - 1200/120 = 30 - 10 = 20.0 min
    assert!((compute_minutes_saved(1200, 120.0) - 20.0).abs() < 1e-6);

    // StatsRepository streak calculation, dedupe, sub-1s pace exclusion, and survival after history delete
    let db = Database::in_memory().expect("db");
    let history = HistoryRepository::new(db.clone());
    let stats = StatsRepository::new(db);

    let entry = history
        .insert(NewHistoryEntry {
            id: Some("e-1".to_owned()),
            raw_text: "one two three four five six".to_owned(),
            duration_ms: Some(3_000),
            app_name: Some("Slack".to_owned()),
            created_at: Some(Utc.with_ymd_and_hms(2026, 10, 5, 12, 0, 0).unwrap()),
            ..Default::default()
        })
        .expect("insert history");

    // Recording twice with same entry_id is idempotent
    let first = stats
        .record(StatRecordInput::from_history_entry(&entry))
        .expect("record 1");
    assert!(first.is_some());
    let dup = stats
        .record(StatRecordInput::from_history_entry(&entry))
        .expect("record dup");
    assert!(dup.is_none());

    // Add 3-day streak ending yesterday (Oct 5, 4, 3) plus a longer earlier streak (Sep 26-30 = 5 days)
    // plus a non-counted "file" entry on Oct 6 that must NOT count toward streak!
    for day in [4, 3, 1] {
        stats
            .record(StatRecordInput {
                recorded_at: Some(Utc.with_ymd_and_hms(2026, 10, day, 10, 0, 0).unwrap()),
                entry_kind: "dictation".to_owned(),
                word_count: 10,
                final_word_count: 10,
                char_count: 50,
                duration_ms: 5_000,
                app_name: Some("Slack".to_owned()),
                ..Default::default()
            })
            .expect("record oct");
    }
    for day in [26, 27, 28, 29, 30] {
        stats
            .record(StatRecordInput {
                recorded_at: Some(Utc.with_ymd_and_hms(2026, 9, day, 10, 0, 0).unwrap()),
                entry_kind: "command".to_owned(),
                word_count: 5,
                final_word_count: 5,
                char_count: 25,
                duration_ms: 2_500,
                ..Default::default()
            })
            .expect("record sep");
    }
    // Sub-1s recording (500 ms) should NOT skew WPM pace
    stats
        .record(StatRecordInput {
            recorded_at: Some(Utc.with_ymd_and_hms(2026, 10, 5, 14, 0, 0).unwrap()),
            entry_kind: "dictation".to_owned(),
            word_count: 50,
            final_word_count: 50,
            char_count: 200,
            duration_ms: 500,
            ..Default::default()
        })
        .expect("record sub-1s");
    // Non-counted "file" entry on Oct 6
    stats
        .record(StatRecordInput {
            recorded_at: Some(Utc.with_ymd_and_hms(2026, 10, 6, 12, 0, 0).unwrap()),
            entry_kind: "file".to_owned(),
            word_count: 500,
            final_word_count: 500,
            char_count: 2500,
            duration_ms: 60_000,
            ..Default::default()
        })
        .expect("record file");

    // Deleting history entry does NOT delete stats
    assert!(history.delete("e-1").expect("delete history"));

    let today = NaiveDate::from_ymd_opt(2026, 10, 6).unwrap();
    let summary = stats
        .summary(&StatsFilter::default(), today, 10)
        .expect("summary");
    // Streak on Oct 6: dictated_today=false (only file entry on Oct 6),
    // current=3 (Oct 5,4,3), longest=6 (Sep 26-30 + Oct 1)
    assert!(!summary.streak.dictated_today);
    assert_eq!(summary.streak.current_days, 3);
    assert_eq!(summary.streak.longest_days, 6);
    // Dictation-filtered WPM pace excludes sub-1s recordings (500 ms) and file rows:
    // 6w/3s + 30w/15s = 36w / 18s = 120.0 WPM
    let dictation_summary = stats
        .summary(
            &StatsFilter {
                entry_kind: Some("dictation".to_owned()),
                ..Default::default()
            },
            today,
            10,
        )
        .expect("dictation summary");
    assert!((dictation_summary.average_wpm - 120.0).abs() < 0.2);
}

#[test]
fn multi_format_history_exporters_srt_vtt_csv_markdown_json() {
    let db = Database::in_memory().expect("db");
    let repo = HistoryRepository::new(db);

    let e1 = repo
        .insert(NewHistoryEntry {
            id: Some("h_1".to_owned()),
            created_at: Some(Utc.with_ymd_and_hms(2026, 3, 15, 14, 30, 0).unwrap()),
            raw_text: "um hello, \"world\"\nline two".to_owned(),
            cleaned_text: Some("Hello, \"world\"\nline two".to_owned()),
            title: Some("Greeting, \"Daily\"".to_owned()),
            duration_ms: Some(3_456),
            model: Some("parakeet-v3".to_owned()),
            app_name: Some("Mail".to_owned()),
            tags: vec!["work".to_owned(), "daily".to_owned()],
            ..Default::default()
        })
        .expect("insert e1");

    let e2 = repo
        .insert(NewHistoryEntry {
            id: Some("h_2".to_owned()),
            created_at: Some(Utc.with_ymd_and_hms(2026, 3, 15, 14, 35, 0).unwrap()),
            raw_text: "Second cue without duration".to_owned(),
            duration_ms: None,
            ..Default::default()
        })
        .expect("insert e2");

    let entries = vec![e1, e2];
    let opts = ExportOptions {
        include_raw: true,
        include_cleaned: true,
        include_metadata: true,
        default_cue_duration_ms: 2_500,
    };

    // SRT: 1-based index, comma millisecond separator, sequential timestamps
    let srt = export_entries(&entries, ExportFormat::Srt, &opts).expect("srt");
    assert!(srt.contains("1\n00:00:00,000 --> 00:00:03,456\nHello, \"world\"\nline two\n\n"));
    assert!(srt.contains("2\n00:00:03,456 --> 00:00:05,956\nSecond cue without duration\n\n"));

    // VTT: WEBVTT header, dot millisecond separator, include_cleaned=false uses raw_text
    let raw_opts = ExportOptions {
        include_cleaned: false,
        default_cue_duration_ms: 100, // clamped to min 500 ms
        ..opts.clone()
    };
    let vtt = export_entries(&entries, ExportFormat::Vtt, &raw_opts).expect("vtt");
    assert!(vtt.starts_with("WEBVTT\n\n"));
    assert!(vtt.contains("00:00:00.000 --> 00:00:03.456\num hello, \"world\"\nline two\n\n"));
    assert!(vtt.contains("00:00:03.456 --> 00:00:03.956\nSecond cue without duration\n\n"));

    // CSV: RFC 4180 quoting for commas, doubled quotes, and embedded newlines
    let csv = export_entries(&entries, ExportFormat::Csv, &opts).expect("csv");
    assert!(csv.starts_with("id,created_at,title,source,duration_ms,word_count,"));
    assert!(csv.contains("\"Greeting, \"\"Daily\"\"\""));
    assert!(csv.contains("\"um hello, \"\"world\"\"\nline two\""));
    assert!(csv.contains("work;daily"));

    // Markdown: heading, metadata bullets, cleaned text + ### Raw section
    let md = export_entries(&entries, ExportFormat::Markdown, &opts).expect("markdown");
    assert!(md.starts_with("# Transcription History Export"));
    assert!(md.contains("## Greeting, \"Daily\""));
    assert!(md.contains("- Model: parakeet-v3"));
    assert!(md.contains("### Raw"));

    // TXT: separator bar, metadata, Raw block
    let txt = export_entries(&entries, ExportFormat::Txt, &opts).expect("txt");
    assert!(txt.contains("[2026-03-15 14:30:00 UTC] parakeet-v3"));
    assert!(txt.contains("Raw:\num hello, \"world\""));

    // JSON: envelope with format_version=1 and entries array
    let json_str = export_entries(&entries, ExportFormat::Json, &opts).expect("json");
    let parsed: Value = serde_json::from_str(&json_str).expect("parse json export");
    assert_eq!(parsed["format_version"], json!(1));
    assert_eq!(parsed["entries"].as_array().unwrap().len(), 2);
}

#[test]
fn backup_member_paths_and_settings_sanitizer_golden_vectors() {
    // Golden member_parts cases from tools/parity/cases/services.backup.py
    let valid_parts: &[(&str, &[&str])] = &[
        ("manifest.json", &["manifest.json"]),
        ("data/recordings/a.wav", &["data", "recordings", "a.wav"]),
        ("data", &["data"]),
        ("data/.hidden", &["data", ".hidden"]),
        ("data/..x", &["data", "..x"]),
        ("data/x..", &["data", "x.."]),
        ("data/été", &["data", "été"]),
        ("data/ x", &["data", " x"]),
        ("data/x ", &["data", "x "]),
    ];
    for &(name, expected) in valid_parts {
        assert_eq!(
            member_parts(name).unwrap_or_else(|e| panic!("expected ok for {name:?}: {e}")),
            expected
        );
    }

    let invalid_parts = [
        "",
        "/data/x",
        "data//x",
        "data/./x",
        "data/../x",
        "data/x/",
        r"data\x",
        "data/x\0y",
        "data/\x1fx",
        "data/a:b",
        "C:/x",
        ".",
        "..",
    ];
    for bad in invalid_parts {
        assert!(
            member_parts(bad).is_err(),
            "member_parts should reject {bad:?}"
        );
    }

    // Golden safe_member cases under OpenWhisper names vs FioriVoce legacy names
    let ow = BackupNames::openwhisper();
    for ok in [
        "manifest.json",
        "data/openwhisper_settings.json",
        "data/openwhisper.db",
        "data/recordings/a.wav",
        "data/recordings/devices/peer/r.wav",
        "data/meetings/m1/mic-000.wav",
        "data/captures/2026/shot.png",
        "data/.recorded_audio-recovery/x/session.json",
        "data/recorded_audio.wav",
        "data/scratchpad.txt",
        "data/meetings.json",
        "data/meetings.json.bak",
    ] {
        assert_eq!(
            safe_member(ok, &ow).unwrap_or_else(|e| panic!("expected safe {ok:?}: {e}")),
            ok
        );
    }
    for rejected in [
        "data/fiorivoce.db",
        "data/transcription_history.json",
        "data/transcription_history.json.bak",
        "data/remote_records",
        "data/remote_records/x.json",
        "data/remote_records/cache/x",
        "data/scratchpad.txt/x",
        "data/openwhisper.db-wal",
        "data/.openwhisper-restore/x",
        "data/Recordings/a.wav",
        "data",
        "other/recordings/a.wav",
        "manifest.json/x",
        "data/../recordings",
        "data/recordings/a:b.wav",
        "MANIFEST.json",
        "data/settings.json",
    ] {
        assert!(
            safe_member(rejected, &ow).is_err(),
            "safe_member should reject {rejected:?} under RustyWhisper names"
        );
    }

    let fv = BackupNames::fiorivoce_legacy();
    assert!(safe_member("data/fiorivoce.db", &fv).is_ok());
    assert!(safe_member("data/fiorivoce_settings.json", &fv).is_ok());
    assert!(safe_member("data/openwhisper.db", &fv).is_err());

    // Golden _scrub & _sanitize_settings cases from services.backup.py
    let scrubbed = scrub_json_value(
        &json!({
            "a": {
                "api_key": "sk-secret",
                "url": "https://user:pw@example.com/v1?key=abc#frag",
                "Headers": { "X-Key": "1" },
                "list": ["https://h/x?y=1", 1, null, true]
            },
            "dictation_snippets": [
                { "text": "https://cal.example.com/dana?ref=email#slots", "password": "drop-me" }
            ],
            "MyToken": "t",
            "cookieJar": 1,
            "Authorization": "Bearer xyz",
            "PRIVATE_KEY_PATH": "/key",
            "credentials_file": "creds.json",
            "secretive": 2,
            "plain": "https://u@h/?q#f",
            "bad_http": "http://",
            "non_http": "ftp://user:pw@host/x?y"
        }),
        false,
    );
    assert!(scrubbed["a"].get("api_key").is_none());
    assert!(scrubbed["a"].get("Headers").is_none());
    assert_eq!(scrubbed["a"]["url"], json!("https://example.com/v1"));
    assert_eq!(scrubbed["a"]["list"][0], json!("https://h/x"));
    // Snippets URLs are exempt, but secret keys inside snippets are still stripped!
    assert_eq!(
        scrubbed["dictation_snippets"][0]["text"],
        json!("https://cal.example.com/dana?ref=email#slots")
    );
    assert!(scrubbed["dictation_snippets"][0].get("password").is_none());
    for dropped in [
        "MyToken",
        "cookieJar",
        "Authorization",
        "PRIVATE_KEY_PATH",
        "credentials_file",
        "secretive",
    ] {
        assert!(
            scrubbed.get(dropped).is_none(),
            "expected {dropped} stripped"
        );
    }
    assert_eq!(scrubbed["plain"], json!("https://h/"));
    assert_eq!(scrubbed["bad_http"], json!(""));
    assert_eq!(scrubbed["non_http"], json!("ftp://user:pw@host/x?y"));

    // sanitize_settings_value disables automation/network/pairings/consents & active actions,
    // while keeping open_link template URLs and dictation_snippets intact
    let sanitized = sanitize_settings_value(&json!({
        "ui_theme": "light",
        "remote_engine_client": { "host": "elsewhere" },
        "remote_host_enabled": true,
        "remote_host_devices": [{ "token_hash": "old" }],
        "remote_records_location": "host",
        "mcp_enabled": true,
        "mcp_tailscale_enabled": true,
        "mcp_events_enabled": true,
        "api_run_actions": true,
        "api_control_recording": true,
        "api_text_filters": true,
        "api_agent_prompts": true,
        "meeting_server_bind": "lan",
        "meeting_web_ui_enabled": true,
        "meeting_context_folder_enabled": true,
        "meeting_context_folder_path": r"C:\Users\dana\Vault",
        "meeting_cloud_consent_given": true,
        "meeting_audio_upload_consent_given": true,
        "automation_webhooks": [{ "url": "https://u:p@h/x?sig=1", "enabled": true }],
        "automation_programs": [{ "program": "curl.exe", "enabled": true }],
        "dictation_snippets": [{ "id": "s1", "trigger": "cal", "text": "https://cal.example.com/?ref=1", "formatted": false }],
        "actions": [
            {
                "id": "w",
                "name": "Slack",
                "kind": "webhook",
                "params": { "url": "https://user:hunter2@hooks.example.com/hook?token=SECRET", "secret": "x" },
                "enabled": true
            },
            {
                "id": "l",
                "name": "Link",
                "kind": "open_link",
                "params": { "template": "https://api.example.com/x?key=LINK-KEY&q={text}" },
                "enabled": true
            },
            {
                "id": "c",
                "name": "Copy",
                "kind": "clipboard",
                "enabled": true
            }
        ]
    }));

    assert_eq!(sanitized["ui_theme"], json!("light"));
    assert_eq!(sanitized["remote_host_enabled"], json!(false));
    assert_eq!(sanitized["remote_records_location"], json!("local"));
    assert_eq!(sanitized["mcp_enabled"], json!(false));
    assert_eq!(sanitized["meeting_server_bind"], json!("localhost"));
    assert_eq!(sanitized["meeting_web_ui_enabled"], json!(false));
    assert_eq!(sanitized["meeting_context_folder_enabled"], json!(false));
    assert_eq!(sanitized["meeting_context_folder_path"], json!(""));
    assert_eq!(sanitized["meeting_cloud_consent_given"], json!(false));
    assert_eq!(
        sanitized["meeting_audio_upload_consent_given"],
        json!(false)
    );
    assert_eq!(sanitized["automation_webhooks"][0]["enabled"], json!(false));
    assert_eq!(
        sanitized["automation_webhooks"][0]["url"],
        json!("https://h/x")
    );
    assert_eq!(sanitized["automation_programs"][0]["enabled"], json!(false));
    assert_eq!(
        sanitized["dictation_snippets"][0]["text"],
        json!("https://cal.example.com/?ref=1")
    );

    let actions = sanitized["actions"].as_array().expect("actions array");
    assert_eq!(actions[0]["enabled"], json!(false));
    assert_eq!(
        actions[0]["params"]["url"],
        json!("https://hooks.example.com/hook")
    );
    assert!(actions[0]["params"].get("secret").is_none());
    // open_link keeps its template query string and remains enabled
    assert_eq!(
        actions[1]["params"]["template"],
        json!("https://api.example.com/x?key=LINK-KEY&q={text}")
    );
    assert_eq!(actions[1]["enabled"], json!(true));
    assert_eq!(actions[2]["enabled"], json!(true));
}

#[test]
fn legacy_python_v12_and_v23_schema_non_destructive_upgrade_invariants() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Legacy Python v12 database: minimal transcription_history & dictation_stats
    let v12_path = tmp.path().join("legacy_v12.db");
    {
        let conn = Connection::open(&v12_path).expect("open raw v12");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER NOT NULL);
            INSERT INTO schema_version (version) VALUES (12);

            CREATE TABLE transcription_history (
                id TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                raw_text TEXT,
                cleaned_text TEXT,
                timestamp TEXT NOT NULL,
                model TEXT NOT NULL,
                audio_file TEXT,
                audio_duration REAL,
                source_name TEXT
            );
            INSERT INTO transcription_history
                (id, text, raw_text, cleaned_text, timestamp, model, audio_file, audio_duration, source_name)
            VALUES
                ('v12-1', 'Cleaned v12 note', 'um v12 note', 'Cleaned v12 note',
                 '2025-11-10T10:15:00Z', 'parakeet-v3', 'recordings/v12.wav', 4.5, 'Quick Record');

            CREATE TABLE dictation_stats (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                entry_id TEXT,
                timestamp TEXT NOT NULL,
                entry_kind TEXT NOT NULL,
                spoken_words INTEGER NOT NULL,
                final_words INTEGER NOT NULL,
                audio_seconds REAL NOT NULL,
                snippets INTEGER NOT NULL
            );
            INSERT INTO dictation_stats
                (entry_id, timestamp, entry_kind, spoken_words, final_words, audio_seconds, snippets)
            VALUES
                ('v12-1', '2025-11-10T10:15:00Z', 'dictation', 3, 3, 4.5, 1);
            "#,
        )
        .expect("seed v12");
    }

    let db12 = migrate_fixture(&v12_path).expect("upgrade v12");
    let h12 = HistoryRepository::new(db12.clone());
    let row = h12.get("v12-1").expect("get v12").expect("row exists");
    assert_eq!(row.raw_text, "um v12 note");
    assert_eq!(row.cleaned_text.as_deref(), Some("Cleaned v12 note"));
    assert_eq!(row.duration_ms, Some(4_500));
    // New inserts work on upgraded v12 table
    let inserted = h12
        .insert(NewHistoryEntry {
            raw_text: "Post upgrade dictation".to_owned(),
            ..Default::default()
        })
        .expect("insert post-upgrade v12");
    assert!(h12.get(&inserted.id).unwrap().is_some());
    // FTS5 rebuilt and searchable
    let hits = h12
        .search("Cleaned", &HistoryFilter::default(), true)
        .expect("fts search v12");
    assert_eq!(hits.len(), 1);
    let s12 = StatsRepository::new(db12);
    let listed_stats = s12.list(&StatsFilter::default()).expect("stats v12");
    assert_eq!(listed_stats.len(), 1);
    assert_eq!(listed_stats[0].word_count, 3);
    assert_eq!(listed_stats[0].duration_ms, 4_500);

    // 2. Legacy Python v23 database: full meetings, participants, segments + 1-col FTS5,
    //    state_items, questions, record_annotations, host_stats
    let v23_path = tmp.path().join("legacy_v23.db");
    {
        let conn = Connection::open(&v23_path).expect("open raw v23");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER NOT NULL);
            INSERT INTO schema_version (version) VALUES (23);

            CREATE TABLE transcription_history (
                id TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                raw_text TEXT,
                cleaned_text TEXT,
                timestamp TEXT NOT NULL,
                model TEXT NOT NULL,
                title TEXT,
                entry_kind TEXT,
                audio_file TEXT,
                audio_duration REAL,
                origin_device_id TEXT
            );
            INSERT INTO transcription_history
                (id, text, raw_text, timestamp, model, title, entry_kind, audio_duration)
            VALUES
                ('v23-h1', 'Roadmap summary', 'roadmap summary', '2026-08-01T09:00:00Z',
                 'parakeet-v3', 'Roadmap', 'dictation', 12.0);

            CREATE TABLE meeting_sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                spool_dir TEXT NOT NULL,
                state_seq INTEGER NOT NULL DEFAULT 1,
                state_json TEXT
            );
            INSERT INTO meeting_sessions
                (id, title, status, started_at, ended_at, spool_dir, state_seq, state_json)
            VALUES
                ('m-v23', 'Architecture Sync', 'ended', '2026-08-01T10:00:00Z',
                 '2026-08-01T10:30:00Z', 'meetings/m-v23', 4, '{"rolling_summary":"Agreed on Rust rewrite."}');

            CREATE TABLE meeting_participants (
                id TEXT PRIMARY KEY,
                meeting_id TEXT NOT NULL REFERENCES meeting_sessions(id),
                display_name TEXT NOT NULL,
                source TEXT NOT NULL DEFAULT 'mic'
            );
            INSERT INTO meeting_participants (id, meeting_id, display_name, source)
            VALUES ('p1', 'm-v23', 'Alice', 'mic');

            CREATE TABLE meeting_segments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                meeting_id TEXT NOT NULL REFERENCES meeting_sessions(id),
                start_s REAL NOT NULL,
                end_s REAL NOT NULL,
                speaker_participant_id TEXT,
                speaker_source TEXT NOT NULL DEFAULT 'mic',
                text TEXT NOT NULL
            );
            CREATE VIRTUAL TABLE meeting_segments_fts USING fts5(
                text, content='meeting_segments', content_rowid='id'
            );
            CREATE TRIGGER meeting_segments_delivery_ai AFTER INSERT ON meeting_segments BEGIN
                INSERT INTO meeting_segments_fts(rowid, text) VALUES (new.id, new.text);
            END;
            INSERT INTO meeting_segments (meeting_id, start_s, end_s, speaker_participant_id, speaker_source, text)
            VALUES ('m-v23', 1.5, 5.25, 'p1', 'mic', 'Parakeet local decoding is super fast.');

            CREATE TABLE meeting_state_items (
                id TEXT PRIMARY KEY,
                meeting_id TEXT NOT NULL REFERENCES meeting_sessions(id),
                kind TEXT NOT NULL,
                text TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'open'
            );
            INSERT INTO meeting_state_items (id, meeting_id, kind, text, status)
            VALUES ('c1', 'm-v23', 'decision', 'Ship Rust core first', 'accepted');

            CREATE TABLE meeting_questions (
                id TEXT PRIMARY KEY,
                meeting_id TEXT NOT NULL REFERENCES meeting_sessions(id),
                text TEXT NOT NULL,
                suggested_answer_text TEXT NOT NULL DEFAULT '',
                thread_json TEXT NOT NULL DEFAULT '[]'
            );
            INSERT INTO meeting_questions (id, meeting_id, text, suggested_answer_text)
            VALUES ('q1', 'm-v23', 'What is the target RAM budget?', 'Under 150 MB idle RSS.');

            CREATE TABLE record_annotations (
                record_kind TEXT NOT NULL,
                record_id TEXT NOT NULL,
                note TEXT NOT NULL,
                tags_json TEXT NOT NULL DEFAULT '[]',
                PRIMARY KEY (record_kind, record_id)
            );
            INSERT INTO record_annotations (record_kind, record_id, note, tags_json)
            VALUES ('transcription', 'v23-h1', 'Keep for Q4 deck', '["q4"]');

            CREATE TABLE host_stats (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                recorded_at TEXT NOT NULL,
                requests INTEGER NOT NULL DEFAULT 1
            );
            INSERT INTO host_stats (recorded_at, requests) VALUES ('2026-08-01T10:00:00Z', 7);
            "#,
        )
        .expect("seed v23");
    }

    let db23 = migrate_fixture(&v23_path).expect("upgrade v23");
    let meetings = MeetingsRepository::new(db23.clone());
    let m = meetings
        .get("m-v23")
        .expect("get migrated meeting")
        .expect("meeting exists");
    assert_eq!(m.title, "Architecture Sync");
    assert!(
        m.state_json
            .as_deref()
            .unwrap_or("")
            .contains("Agreed on Rust rewrite.")
    );

    let segs = meetings.list_segments("m-v23").expect("list segments");
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].start_ms, 1_500);
    assert_eq!(segs[0].end_ms, 5_250);
    assert_eq!(segs[0].text, "Parakeet local decoding is super fast.");

    // Rebuilt 2-column meeting_segments_fts is searchable
    let search_hits = meetings
        .search_all("Parakeet", &MeetingSearchOptions::default())
        .expect("search migrated meeting");
    assert!(!search_hits.is_empty());

    // Original Python tables remain intact (non-destructive!)
    db23.with_conn(|conn| {
        let host_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM host_stats", [], |r| r.get(0))?;
        assert_eq!(host_count, 1);
        let legacy_sessions: i64 =
            conn.query_row("SELECT COUNT(*) FROM meeting_sessions", [], |r| r.get(0))?;
        assert_eq!(legacy_sessions, 1);
        Ok(())
    })
    .expect("legacy tables preserved");
}

#[test]
fn stats_app_breakdown_real_sqlite_without_fake_data() {
    let db = Database::in_memory().expect("in-memory db");
    let stats = StatsRepository::new(db);

    // Empty database MUST return an empty vec — zero synthetic/baseline apps!
    let empty = stats
        .app_breakdown(&StatsFilter::default(), 0)
        .expect("empty breakdown");
    assert!(empty.is_empty());

    // Record real dictation rows across apps (plus one unnamed row that must be excluded).
    for (app, words, chars, duration_ms, kind) in [
        (Some("VS Code"), 120, 620, 45_000, "dictation"),
        (Some("VS Code"), 80, 410, 30_000, "dictation"),
        (Some("Slack"), 100, 500, 35_000, "dictation"),
        (Some("Notion"), 100, 480, 40_000, "command"),
        (None, 50, 250, 20_000, "dictation"),
        (Some("   "), 25, 120, 10_000, "dictation"),
    ] {
        stats
            .record(StatRecordInput {
                recorded_at: Some(Utc.with_ymd_and_hms(2026, 10, 6, 12, 0, 0).unwrap()),
                entry_kind: kind.to_owned(),
                word_count: words,
                final_word_count: words,
                char_count: chars,
                duration_ms,
                app_name: app.map(str::to_owned),
                ..Default::default()
            })
            .expect("record stat");
    }

    let all = stats
        .app_breakdown(&StatsFilter::default(), 0)
        .expect("full breakdown");
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].app_name, "VS Code");
    assert_eq!(all[0].dictations, 2);
    assert_eq!(all[0].words, 200);
    assert_eq!(all[0].chars, 1030);
    assert_eq!(all[0].duration_ms, 75_000);
    assert!((all[0].percentage - 50.0).abs() < 1e-6);

    // Tie in words (100 vs 100) and dictations (1 vs 1) sorts alphabetically: Notion before Slack.
    assert_eq!(all[1].app_name, "Notion");
    assert_eq!(all[1].dictations, 1);
    assert_eq!(all[1].words, 100);
    assert!((all[1].percentage - 25.0).abs() < 1e-6);

    assert_eq!(all[2].app_name, "Slack");
    assert_eq!(all[2].dictations, 1);
    assert_eq!(all[2].words, 100);
    assert!((all[2].percentage - 25.0).abs() < 1e-6);

    // Limit truncates AFTER computing accurate percentages across all matching rows.
    let top1 = stats
        .app_breakdown(&StatsFilter::default(), 1)
        .expect("top 1");
    assert_eq!(top1.len(), 1);
    assert_eq!(top1[0].app_name, "VS Code");
    assert!((top1[0].percentage - 50.0).abs() < 1e-6);

    // Filtering by entry_kind works cleanly.
    let cmd_only = stats
        .app_breakdown(
            &StatsFilter {
                entry_kind: Some("command".to_owned()),
                ..Default::default()
            },
            0,
        )
        .expect("command breakdown");
    assert_eq!(cmd_only.len(), 1);
    assert_eq!(cmd_only[0].app_name, "Notion");
    assert!((cmd_only[0].percentage - 100.0).abs() < 1e-6);

    // Verify camelCase JSON contract matches UI `AppUsageBreakdown`.
    let json_val = serde_json::to_value(&all[0]).expect("serialize AppBreakdown");
    assert_eq!(json_val["appName"], json!("VS Code"));
    assert_eq!(json_val["dictations"], json!(2));
    assert_eq!(json_val["words"], json!(200));
    assert_eq!(json_val["durationMs"], json!(75_000));
    assert_eq!(json_val["percentage"], json!(50.0));
}

#[test]
fn services_history_calendar_golden_vectors() {
    let pacific = CalendarTimezone::UsPacific;
    let minus_7 = CalendarTimezone::fixed_hours(-7).unwrap();
    let plus_9 = CalendarTimezone::fixed_hours(9).unwrap();

    // 1. local_wall_time: DST transitions, compact ISO, week dates, overflow/underflow, invalid.
    assert_eq!(
        local_wall_time(Some("2026-09-01T05:30:00+00:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-08-31 22:30:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-09-01T05:30:00Z"), plus_9)
            .unwrap()
            .to_string(),
        "2026-09-01 14:30:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-09-01T05:30:00"), plus_9)
            .unwrap()
            .to_string(),
        "2026-09-01 05:30:00"
    );
    assert_eq!(
        local_wall_time(Some(" 2026-09-01T05:30:00Z "), minus_7)
            .unwrap()
            .to_string(),
        "2026-08-31 22:30:00"
    );
    assert_eq!(local_wall_time(Some(""), pacific), None);
    assert_eq!(local_wall_time(None, pacific), None);
    assert_eq!(local_wall_time(Some("yesterday"), pacific), None);
    assert_eq!(
        local_wall_time(Some("2026-09-01T05:30:00ZZ"), pacific),
        None
    );

    // US Pacific DST spring forward (2026-03-08 01:59 PST -> 03:00 PDT) and fall back (2026-11-01 01:30 PDT -> 01:30 PST).
    assert_eq!(
        local_wall_time(Some("2026-03-08T09:59:00+00:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-03-08 01:59:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-03-08T10:00:00+00:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-03-08 03:00:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-11-01T08:30:00+00:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-11-01 01:30:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-11-01T09:30:00+00:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-11-01 01:30:00"
    );

    // Year rollover, fractional seconds, date-only, compact ISO, ISO week date, year bounds.
    assert_eq!(
        local_wall_time(Some("2026-12-31T23:30:00-01:00"), plus_9)
            .unwrap()
            .to_string(),
        "2027-01-01 09:30:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-10-05T23:30:00.250000+02:00"), minus_7)
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string(),
        "2026-10-05T14:30:00.250000"
    );
    assert_eq!(
        local_wall_time(Some("2026-10-05"), minus_7)
            .unwrap()
            .to_string(),
        "2026-10-05 00:00:00"
    );
    assert_eq!(
        local_wall_time(Some("20261005T233000Z"), plus_9)
            .unwrap()
            .to_string(),
        "2026-10-06 08:30:00"
    );
    assert_eq!(
        local_wall_time(Some("2026-W36-2T10:00"), pacific)
            .unwrap()
            .to_string(),
        "2026-09-01 10:00:00"
    );
    assert_eq!(
        local_wall_time(Some("9999-12-31T23:00:00-05:00"), plus_9),
        None
    );
    assert!(local_wall_time(Some("9999-12-31T23:00:00-05:00"), minus_7).is_some());
    assert_eq!(
        local_wall_time(Some("0001-01-01T00:00:00+05:00"), minus_7),
        None
    );
    assert!(local_wall_time(Some("0001-01-01T00:00:00+05:00"), plus_9).is_some());
    assert_eq!(
        local_wall_time(Some("1969-12-31T23:59:59+00:00"), minus_7)
            .unwrap()
            .to_string(),
        "1969-12-31 16:59:59"
    );

    // 2. All 29 classify_source cases from tools/parity/cases/services.history_calendar.py.
    let classify_cases: &[(Option<&str>, Option<&str>, CalendarKind, &str)] = &[
        (None, None, CalendarKind::Dictation, ""),
        (Some(""), None, CalendarKind::Dictation, ""),
        (Some("Quick Record"), None, CalendarKind::Dictation, ""),
        (
            Some("Quick Record · Email"),
            None,
            CalendarKind::Dictation,
            "Email",
        ),
        (
            Some("interview.wav"),
            None,
            CalendarKind::File,
            "interview.wav",
        ),
        (
            Some("3 files: a.mp3, b.mp3, c.mp3"),
            None,
            CalendarKind::File,
            "3 files: a.mp3, b.mp3, c.mp3",
        ),
        (
            Some("Quick Recordings.m4a"),
            None,
            CalendarKind::File,
            "Quick Recordings.m4a",
        ),
        (
            Some("Quick Record · Email"),
            Some("dictation"),
            CalendarKind::Dictation,
            "Email",
        ),
        (
            Some("Quick Record"),
            Some("command"),
            CalendarKind::Dictation,
            "Command",
        ),
        (
            Some("Transform · Polish"),
            Some("transform"),
            CalendarKind::Dictation,
            "Transform · Polish",
        ),
        (
            Some("Polish"),
            Some("transform"),
            CalendarKind::Dictation,
            "Transform · Polish",
        ),
        (
            None,
            Some("transform"),
            CalendarKind::Dictation,
            "Transform",
        ),
        (
            Some("Quick Record"),
            Some("file"),
            CalendarKind::File,
            "Quick Record",
        ),
        (
            Some("call.m4a"),
            Some("file"),
            CalendarKind::File,
            "call.m4a",
        ),
        (
            Some("Action · Send it"),
            Some("action"),
            CalendarKind::Dictation,
            "Action · Send it",
        ),
        (
            Some("Action · "),
            Some("action"),
            CalendarKind::Dictation,
            "Action",
        ),
        (None, Some("action"), CalendarKind::Dictation, "Action"),
        (
            Some("Notes"),
            Some("walkthrough"),
            CalendarKind::Dictation,
            "Walkthrough",
        ),
        (
            Some("  Quick Record ·  Work  "),
            None,
            CalendarKind::Dictation,
            "Work",
        ),
        (
            Some("Quick Record·Email"),
            None,
            CalendarKind::Dictation,
            "Email",
        ),
        (
            Some("Quick Record  ·  Email"),
            None,
            CalendarKind::Dictation,
            "Email",
        ),
        (
            Some("memo.wav"),
            Some("dictation"),
            CalendarKind::Dictation,
            "memo.wav",
        ),
        (
            Some("memo.wav"),
            Some("  Dictation "),
            CalendarKind::Dictation,
            "memo.wav",
        ),
        (
            Some("memo.wav"),
            Some("meeting"),
            CalendarKind::File,
            "memo.wav",
        ),
        (
            Some("memo.wav"),
            Some("failed_recording"),
            CalendarKind::File,
            "memo.wav",
        ),
        (Some(""), Some("file"), CalendarKind::File, ""),
        (Some("Quick Record · "), None, CalendarKind::Dictation, ""),
        (
            Some("Transform ·   Fix tone  "),
            Some("TRANSFORM"),
            CalendarKind::Dictation,
            "Transform · Fix tone",
        ),
        (
            Some("\u{00a0}Quick Record\u{2003}"),
            None,
            CalendarKind::Dictation,
            "",
        ),
    ];
    for &(src, kind, exp_kind, exp_label) in classify_cases {
        assert_eq!(
            classify_source(src, kind),
            (exp_kind, exp_label.to_owned()),
            "classify_source({src:?}, {kind:?})"
        );
    }

    // 3. record_place & place_label.
    assert_eq!(record_place(None, None), CalendarPlace::here());
    assert_eq!(
        record_place(Some("jed"), None),
        CalendarPlace::on_host("jed")
    );
    assert_eq!(
        record_place(Some("  "), Some("laptop")),
        CalendarPlace::from_device("laptop")
    );
    assert_eq!(
        record_place(Some("jed"), Some("laptop")),
        CalendarPlace::on_host("jed")
    );
    assert_eq!(
        record_place(None, Some(" laptop ")),
        CalendarPlace::from_device("laptop")
    );
    assert_eq!(place_label(None), "Everywhere");
    assert_eq!(place_label(Some(&CalendarPlace::here())), "This computer");
    assert_eq!(
        place_label(Some(&CalendarPlace::from_device("laptop"))),
        "From laptop"
    );
    assert_eq!(
        place_label(Some(&CalendarPlace::on_host("jed"))),
        "Kept on jed"
    );
    assert_eq!(
        place_label(Some(&CalendarPlace::new("elsewhere", "x"))),
        "This computer"
    );

    // 4. Milestones & ordinals.
    for (n, expected) in [
        (-1000, false),
        (0, false),
        (1, true),
        (2, false),
        (9, false),
        (10, true),
        (11, false),
        (50, true),
        (100, true),
        (250, true),
        (251, false),
        (500, true),
        (999, false),
        (1000, true),
        (1500, false),
        (2000, true),
        (3000, true),
        (10000, true),
    ] {
        assert_eq!(is_milestone(n), expected, "is_milestone({n})");
    }
    for (n, expected) in [
        (0, "0th"),
        (1, "1st"),
        (2, "2nd"),
        (3, "3rd"),
        (4, "4th"),
        (10, "10th"),
        (11, "11th"),
        (12, "12th"),
        (13, "13th"),
        (14, "14th"),
        (20, "20th"),
        (21, "21st"),
        (22, "22nd"),
        (23, "23rd"),
        (101, "101st"),
        (111, "111th"),
        (112, "112th"),
        (113, "113th"),
        (121, "121st"),
        (1000, "1,000th"),
        (1001, "1,001st"),
        (1011, "1,011th"),
        (1_234_567, "1,234,567th"),
        (-1, "-1st"),
        (-11, "-11th"),
        (-21, "-21st"),
        (-1000, "-1,000th"),
    ] {
        assert_eq!(ordinal_suffix(n), expected, "ordinal_suffix({n})");
    }
    assert_eq!(milestone_text(1), "Your first recording");
    assert_eq!(milestone_text(10), "Your 10th recording");
    assert_eq!(milestone_text(1000), "Your 1,000th recording");
    assert_eq!(milestone_text(1002), "Your 1,002nd recording");

    // 5. Month math, month_weeks, and query_bounds.
    assert_eq!(
        shift_month(MonthKey::new(2026, 12), 1),
        MonthKey::new(2027, 1)
    );
    assert_eq!(
        shift_month(MonthKey::new(2026, 1), -1),
        MonthKey::new(2025, 12)
    );
    assert_eq!(
        shift_month(MonthKey::new(2026, 9), -21),
        MonthKey::new(2024, 12)
    );
    assert_eq!(
        shift_month(MonthKey::new(2026, 9), 0),
        MonthKey::new(2026, 9)
    );
    assert_eq!(
        shift_month(MonthKey::new(2026, 9), 27),
        MonthKey::new(2028, 12)
    );
    assert_eq!(shift_month(MonthKey::new(1, 1), -1), MonthKey::new(0, 12));
    assert_eq!(
        month_distance(MonthKey::new(2026, 7), MonthKey::new(2026, 5)),
        2
    );
    assert_eq!(
        month_distance(MonthKey::new(2025, 12), MonthKey::new(2027, 1)),
        13
    );
    assert_eq!(
        month_key(NaiveDate::from_ymd_opt(2026, 9, 30).unwrap()),
        MonthKey::new(2026, 9)
    );

    let sep_sun = month_weeks(2026, 9, 6).expect("Sep 2026 Sunday-first");
    assert_eq!(sep_sun.len(), 5);
    assert_eq!(sep_sun[0][0], NaiveDate::from_ymd_opt(2026, 8, 30).unwrap());
    assert_eq!(sep_sun[4][6], NaiveDate::from_ymd_opt(2026, 10, 3).unwrap());
    // Feb 2015 Sunday-first fits in exactly 4 weeks!
    assert_eq!(month_weeks(2015, 2, 6).unwrap().len(), 4);
    assert_eq!(month_weeks(2026, 5, 13), month_weeks(2026, 5, 6));
    assert_eq!(month_weeks(2026, 5, -1), month_weeks(2026, 5, 6));
    assert_eq!(month_weeks(2026, 13, 6), None);
    assert_eq!(month_weeks(1, 1, 6), None);
    assert_eq!(month_weeks(9999, 12, 0), None);

    assert_eq!(
        query_bounds(2026, 9),
        Some(("2026-08-31".to_owned(), "2026-10-02".to_owned()))
    );
    assert_eq!(
        query_bounds(2026, 12),
        Some(("2026-11-30".to_owned(), "2027-01-02".to_owned()))
    );
    assert_eq!(
        query_bounds(2028, 2),
        Some(("2028-01-31".to_owned(), "2028-03-02".to_owned()))
    );
    assert_eq!(query_bounds(2026, 13), None);
    assert_eq!(query_bounds(1, 1), None);
    assert_eq!(query_bounds(9999, 12), None);
    assert_eq!(
        query_bounds(9999, 11),
        Some(("9999-10-31".to_owned(), "9999-12-02".to_owned()))
    );

    // 6. entry_item & CalendarItem label/location rules.
    let when = NaiveDateTime::parse_from_str("2026-08-31T22:30:00", "%Y-%m-%dT%H:%M:%S").unwrap();
    let cmd_item = entry_item(
        &CalendarEntryInput {
            id: "e1",
            text: "  ",
            source_name: Some("Quick Record"),
            entry_kind: Some("command"),
            ..Default::default()
        },
        when,
        "",
    );
    assert_eq!(cmd_item.kind, CalendarKind::Dictation);
    assert_eq!(cmd_item.title, "Command");
    assert_eq!(cmd_item.preview, "");
    assert_eq!(cmd_item.label(), "Command");

    let email_item = entry_item(
        &CalendarEntryInput {
            id: "e2",
            text: "hello there",
            source_name: Some("Quick Record · Email"),
            ..Default::default()
        },
        when,
        "jed",
    );
    assert_eq!(email_item.label(), "hello there");
    assert_eq!(
        email_item.location(),
        ("Also on jed".to_owned(), "Kept here and on jed".to_owned())
    );

    let meeting_on_host = CalendarItem {
        kind: CalendarKind::Meeting,
        record_id: "m1".to_owned(),
        when,
        title: String::new(),
        preview: String::new(),
        seconds: 0.0,
        place: CalendarPlace::on_host("jed"),
        also_on: "jed".to_owned(),
    };
    assert_eq!(meeting_on_host.label(), "Meeting");
    assert_eq!(
        meeting_on_host.location(),
        (
            "On jed".to_owned(),
            "Kept on jed; opened from there".to_owned()
        )
    );

    // 7. Full synthetic _RECORDS CalendarIndex parity (59 valid marks: 19 valid + 40 July rows; d19 invalid skipped).
    type RawCalendarRow<'a> = (
        String,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
        Option<&'a str>,
        f64,
    );
    let mut raw_records: Vec<RawCalendarRow<'_>> = vec![
        (
            "d01".to_owned(),
            "2026-08-30T15:00:00+00:00",
            Some("Quick Record"),
            None,
            None,
            4.5,
        ),
        (
            "d02".to_owned(),
            "2026-08-31T07:30:00+00:00",
            None,
            Some("dictation"),
            None,
            10.0,
        ),
        (
            "d03".to_owned(),
            "2026-09-01T05:30:00+00:00",
            Some("Quick Record · Email"),
            None,
            None,
            0.0,
        ),
        (
            "d04".to_owned(),
            "2026-09-01T05:30:00",
            Some("notes.wav"),
            None,
            None,
            12.5,
        ),
        (
            "d05".to_owned(),
            "2026-09-01T16:00:00+00:00",
            Some("Quick Record"),
            Some("command"),
            None,
            0.0,
        ),
        (
            "d06".to_owned(),
            "2026-09-01T17:00:00+00:00",
            Some("Transform · Polish"),
            Some("transform"),
            None,
            2.25,
        ),
        (
            "d07".to_owned(),
            "2026-09-02T18:00:00+00:00",
            Some("call.m4a"),
            Some("file"),
            Some("laptop"),
            600.0,
        ),
        (
            "d08".to_owned(),
            "2026-09-03T12:00:00+00:00",
            Some("Action · Send"),
            Some("action"),
            Some("Laptop"),
            1.0,
        ),
        (
            "d09".to_owned(),
            "2026-09-03T12:00:00+00:00",
            None,
            Some("walkthrough"),
            Some("desk"),
            30.0,
        ),
        (
            "d10".to_owned(),
            "2026-09-15T12:00:00+00:00",
            Some("Quick Recordings.m4a"),
            None,
            None,
            0.5,
        ),
        (
            "d11".to_owned(),
            "2026-09-30T23:30:00+00:00",
            Some("Quick Record"),
            None,
            None,
            1.0,
        ),
        (
            "d12".to_owned(),
            "2026-10-01T06:59:00+00:00",
            None,
            None,
            None,
            0.0,
        ),
        (
            "d13".to_owned(),
            "2026-10-01T07:00:00+00:00",
            Some("x.mp3"),
            Some("FILE"),
            None,
            3.0,
        ),
        (
            "d14".to_owned(),
            "2026-11-01T08:30:00+00:00",
            None,
            Some("dictation"),
            None,
            1.0,
        ),
        (
            "d15".to_owned(),
            "2026-11-01T09:30:00+00:00",
            None,
            Some("dictation"),
            None,
            1.0,
        ),
        (
            "d16".to_owned(),
            "2026-03-08T09:59:00+00:00",
            None,
            None,
            None,
            1.0,
        ),
        (
            "d17".to_owned(),
            "2026-03-08T10:00:00+00:00",
            None,
            None,
            None,
            1.0,
        ),
        (
            "d18".to_owned(),
            "2025-12-31T20:00:00+00:00",
            None,
            None,
            None,
            1.0,
        ),
        ("d19".to_owned(), "not a time", None, None, None, 1.0),
        (
            "d20".to_owned(),
            "2026-05-02T09:00:00",
            Some("Quick Record"),
            None,
            None,
            7.0,
        ),
    ];
    let july_stamps: Vec<String> = (0..40)
        .map(|n| format!("2026-07-{:02}T{:02}:15:00+00:00", 1 + (n % 28), n % 24))
        .collect();
    for (n, stamp) in july_stamps.iter().enumerate() {
        raw_records.push((
            format!("r{n:02}"),
            stamp.as_str(),
            None,
            Some("dictation"),
            None,
            (n as f64) / 4.0,
        ));
    }

    let marks: Vec<Mark> = raw_records
        .iter()
        .filter_map(|(id, stamp, src, kind, origin, secs)| {
            let w = local_wall_time(Some(stamp), pacific)?;
            let (ck, _) = classify_source(*src, *kind);
            let place = origin
                .map(CalendarPlace::from_device)
                .unwrap_or_else(CalendarPlace::here);
            Some(Mark {
                when: w,
                kind: ck,
                place,
                record_id: id.clone(),
                seconds: *secs,
            })
        })
        .collect();

    let index = CalendarIndex::new(marks);
    assert_eq!(index.marks().len(), 59); // d19 ("not a time") skipped
    // Milestones: 1st = d18 (2025-12-31), 10th, and 50th exist!
    assert_eq!(index.milestone("d18"), Some(1));
    assert_eq!(index.milestone(&index.marks()[9].record_id), Some(10));
    assert_eq!(index.milestone(&index.marks()[49].record_id), Some(50));

    // Places ordering: Here first, then From sorted case-insensitively ("desk", "Laptop", "laptop").
    let places = index.places();
    assert_eq!(places[0], CalendarPlace::here());
    assert_eq!(places[1], CalendarPlace::from_device("desk"));
    assert_eq!(places[2].name.to_lowercase(), "laptop");

    // Streak on 2026-09-03 in Pacific: Aug 30 (d01), Aug 31 (d02+d03), Sep 1 (d04..d06), Sep 2 (d07), Sep 3 (d08+d09) = 5 days!
    assert_eq!(
        index.streak(NaiveDate::from_ymd_opt(2026, 9, 3).unwrap()),
        5
    );
    // Alive through 2026-09-04 even with nothing recorded yet on Sep 4!
    assert_eq!(
        index.streak(NaiveDate::from_ymd_opt(2026, 9, 4).unwrap()),
        5
    );
    // Broken by 2026-09-05.
    assert_eq!(
        index.streak(NaiveDate::from_ymd_opt(2026, 9, 5).unwrap()),
        0
    );

    // Month bucketing: in Pacific, d12 (2026-10-01T06:59Z) is 2026-09-30 23:59 PDT (September!),
    // while d13 (2026-10-01T07:00Z) is 2026-10-01 00:00 PDT (October!).
    let oct_stats = index.month_stats(2026, 10, None, None);
    assert_eq!(oct_stats.count, 1);
    let sep_stats = index.month_stats(2026, 9, None, None);
    assert_eq!(
        sep_stats.busiest,
        Some((NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(), 3))
    );

    // In Pacific PDT, r00 (2026-07-01T00:15Z) falls on 2026-06-30 17:15 PDT, so 2026-06 is populated!
    assert_eq!(
        index.nearest_month(MonthKey::new(2026, 6), None, None),
        Some(MonthKey::new(2026, 6))
    );
    // Nearest month tie-break: 2026-04 is empty and equidistant to 2026-03 and 2026-05 -> earlier (2026-03) wins!
    assert_eq!(
        index.nearest_month(MonthKey::new(2026, 4), None, None),
        Some(MonthKey::new(2026, 3))
    );
    let meeting_only: BTreeSet<CalendarKind> = [CalendarKind::Meeting].into_iter().collect();
    assert_eq!(
        index.nearest_month(MonthKey::new(2026, 7), Some(&meeting_only), None),
        None
    );

    // SQLite DB loader integration check.
    let db = Database::in_memory().expect("db");
    let hrepo = HistoryRepository::new(db.clone());
    hrepo
        .insert(NewHistoryEntry {
            id: Some("cal-db-1".to_owned()),
            raw_text: "hello calendar".to_owned(),
            created_at: Some(Utc.with_ymd_and_hms(2026, 9, 1, 15, 0, 0).unwrap()),
            duration_ms: Some(4_500),
            ..Default::default()
        })
        .expect("insert");
    let loaded_idx = CalendarIndex::load_from_db(&db, pacific).expect("load_from_db");
    assert_eq!(loaded_idx.marks().len(), 1);
    assert_eq!(loaded_idx.marks()[0].record_id, "cal-db-1");
}

#[test]
fn services_backup_manager_and_dto_golden_vectors() {
    // 1. All 15 _auto_name cases from tools/parity/cases/services.backup_manager.py.
    let a1 = "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaa.owbackup";
    let a2 = "OpenWhisper-auto-20261002T000000Z-bbbbbbbbbbbb.owbackup";
    let a3 = "OpenWhisper-auto-20261003T000000Z-cccccccccccc.owbackup";
    let a4 = "OpenWhisper-auto-20261004T000000Z-dddddddddddd.owbackup";
    assert!(BackupSchedule::is_auto_backup_name(a1));
    assert!(BackupSchedule::is_auto_backup_name(a2));
    for bad in [
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000Z-AAAAAAAAAAAA.owbackup",
        "OpenWhisper-auto-2026100T000000Z-aaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000-aaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaa.owbackup\n",
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaa.OWBACKUP",
        "openwhisper-auto-20261001T000000Z-aaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaa.owbackup.tmp",
        "xOpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-\u{0662}\u{0660}\u{0662}\u{0666}\u{0661}\u{0660}\u{0660}\u{0661}T000000Z-aaaaaaaaaaaa.owbackup",
        "OpenWhisper-auto-20261001T000000Z-aaaaaaaaaaaaxowbackup",
        "",
    ] {
        assert!(
            !BackupSchedule::is_auto_backup_name(bad),
            "expected invalid auto_name: {bad:?}"
        );
    }

    // 2. next_backup_at_unix golden cases.
    assert_eq!(
        next_backup_at_unix(BackupFrequency::Off, None, 86_401.0, 0.0),
        None
    );
    assert_eq!(
        next_backup_at_unix(BackupFrequency::Daily, Some(0.0), 86_401.0, 0.0),
        Some(86_401.0)
    );
    assert_eq!(
        next_backup_at_unix(BackupFrequency::Daily, Some(86_401.0), 86_401.0, 0.0),
        Some(172_801.0)
    );
    assert_eq!(
        next_backup_at_unix(BackupFrequency::Daily, Some(86_401.5), 90_000.25, 0.0),
        Some(172_801.5)
    );
    assert_eq!(
        next_backup_at_unix(BackupFrequency::Weekly, Some(86_401.0), 86_401.0, 0.0),
        Some(86_401.0 + 7.0 * 86_400.0)
    );
    assert_eq!(
        next_backup_at_unix(
            BackupFrequency::Weekly,
            Some(86_401.0),
            86_401.0 + 8.0 * 86_400.0,
            0.0
        ),
        Some(86_401.0 + 8.0 * 86_400.0)
    );
    assert_eq!(
        next_backup_at_unix(
            BackupFrequency::Daily,
            Some(86_401.0),
            2.0 * 86_400.0 + 86_401.0,
            2.0 * 86_400.0 + 86_401.0 + 600.0
        ),
        Some(2.0 * 86_400.0 + 86_401.0 + 600.0)
    );
    assert_eq!(
        next_backup_at_unix(
            BackupFrequency::Daily,
            Some(1_700_000_000.0),
            1_700_000_100.5,
            1_700_000_050.0
        ),
        Some(1_700_086_400.0)
    );

    // 3. _load_preferences & _load_preferences_bytes field-by-field sanitization.
    let now = 86_401.0;
    for raw in [
        None,
        Some("{}"),
        Some("[]"),
        Some("not json"),
        Some(""),
        Some("\u{feff}{}"),
    ] {
        let p = parse_backup_preferences_str(raw, now);
        assert_eq!(p.frequency, BackupFrequency::Off);
        assert_eq!(p.retention_count, 5);
        assert_eq!(p.last_auto_at, 0.0);
        assert!(p.last_backup.is_none());
        assert!(p.scheduled_archives.is_empty());
    }
    let valid_mix = parse_backup_preferences_str(
        Some(
            r#"{"frequency": "daily", "retention_count": 3, "destination": "D:\\Backups",
                "last_backup": {"path": "D:\\Backups\\x.owbackup", "file_count": 2},
                "last_auto_at": 86000.5, "scheduled_archives": ["a", 1, null, "b"], "extra": 1}"#,
        ),
        now,
    );
    assert_eq!(valid_mix.frequency, BackupFrequency::Daily);
    assert_eq!(valid_mix.retention_count, 3);
    assert_eq!(valid_mix.destination, r"D:\Backups");
    assert!(valid_mix.last_backup.is_some());
    assert_eq!(valid_mix.last_auto_at, 86_000.5);
    assert_eq!(valid_mix.scheduled_archives, vec!["a", "b"]);

    // Reject wrong types/ranges per field without dropping valid siblings.
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"frequency": "Daily", "retention_count": 0}"#), now)
            .frequency,
        BackupFrequency::Off
    );
    assert_eq!(
        parse_backup_preferences_str(
            Some(r#"{"frequency": "weekly", "retention_count": 100}"#),
            now
        )
        .retention_count,
        100
    );
    for bad_ret in [
        r#"{"retention_count": 101}"#,
        r#"{"retention_count": true}"#,
        r#"{"retention_count": 5.0}"#,
        r#"{"retention_count": -3}"#,
    ] {
        assert_eq!(
            parse_backup_preferences_str(Some(bad_ret), now).retention_count,
            5,
            "retention_count fallback for {bad_ret}"
        );
    }
    assert!(
        parse_backup_preferences_str(Some(r#"{"last_backup": {"path": 5}}"#), now)
            .last_backup
            .is_none()
    );
    assert!(
        parse_backup_preferences_str(Some(r#"{"last_backup": {"created_at": "x"}}"#), now)
            .last_backup
            .is_none()
    );
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"last_auto_at": -1}"#), now).last_auto_at,
        0.0
    );
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"last_auto_at": 172801}"#), now).last_auto_at,
        172_801.0
    );
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"last_auto_at": 172802}"#), now).last_auto_at,
        0.0
    );
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"last_auto_at": true}"#), now).last_auto_at,
        0.0
    );
    assert_eq!(
        parse_backup_preferences_str(Some(r#"{"last_auto_at": "86400"}"#), now).last_auto_at,
        0.0
    );
    // Cap scheduled_archives at last 1000.
    let many_json = format!(
        r#"{{"scheduled_archives": [{}]}}"#,
        (0..1003)
            .map(|i| format!(r#""p{i}""#))
            .collect::<Vec<_>>()
            .join(",")
    );
    let capped = parse_backup_preferences_str(Some(&many_json), now);
    assert_eq!(capped.scheduled_archives.len(), 1000);
    assert_eq!(capped.scheduled_archives[0], "p3");
    assert_eq!(capped.scheduled_archives[999], "p1002");

    // Duplicate key keeps last value; Unicode path preserved; corrupt/non-UTF-8 bytes fall back.
    assert_eq!(
        parse_backup_preferences_str(
            Some(r#"{"frequency": "daily", "frequency": "weekly"}"#),
            now
        )
        .frequency,
        BackupFrequency::Weekly
    );
    assert_eq!(
        parse_backup_preferences_str(
            Some("{\"destination\": \"C:\\\\Users\\\\dana\\\\B\u{00e4}ckups\"}"),
            now
        )
        .destination,
        "C:\\Users\\dana\\B\u{00e4}ckups"
    );
    for bad_bytes in [
        b"{\"frequency\"".as_slice(),
        &[0x7b, 0x22, 0x64, 0x22, 0x3a, 0x22, 0xff, 0x22, 0x7d],
        &[0xff, 0xfe, 0x7b, 0x00, 0x7d, 0x00],
    ] {
        let p = parse_backup_preferences_bytes(bad_bytes, now);
        assert_eq!(p.frequency, BackupFrequency::Off);
        assert_eq!(p.retention_count, 5);
    }

    // 4. _prune_automatic_backups edge cases (manual, unrecorded auto, subdirs, dirs, dotdot, dupes, lowercase).
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    let backups = root.join("backups");
    fs::create_dir_all(backups.join("sub")).unwrap();
    fs::create_dir_all(root.join("other")).unwrap();
    fs::create_dir_all(backups.join(a1)).unwrap(); // directory named like A1 must NOT be deleted!
    // Use a distinct timestamp so this file cannot alias a2 on case-insensitive volumes.
    let lowercase = "openwhisper-auto-20260930t000000z-eeeeeeeeeeee.owbackup";
    for rel in [
        format!("backups/{a2}"),
        format!("backups/{a3}"),
        format!("backups/{a4}"),
        "backups/my-manual.owbackup".to_owned(),
        "backups/notes.txt".to_owned(),
        format!("backups/sub/{a2}"),
        format!("other/{a2}"),
        format!("backups/{lowercase}"),
    ] {
        fs::write(root.join(&rel), b"x").unwrap();
    }
    let mut sched = BackupSchedule {
        frequency: BackupFrequency::Daily,
        retention_count: 1,
        destination: backups.clone(),
        scheduled_archives: vec![
            backups.join(a1),                            // dir -> ignored
            backups.join("my-manual.owbackup"),          // manual -> ignored
            backups.join("sub").join(a2),                // subdir -> ignored
            root.join("other").join(a2),                 // outside dest -> ignored
            backups.join(lowercase),                     // wrong case -> ignored
            backups.join("..").join("backups").join(a2), // dotdot resolves inside dest -> pruned!
            backups.join(a2),                            // duplicate of above -> deduped!
            backups.join(a3),                            // newest recorded -> kept!
        ],
        ..Default::default()
    };
    let removed = sched.prune_old_backups().expect("prune");
    assert_eq!(removed.len(), 1);
    assert!(!backups.join(a2).exists(), "a2 pruned");
    assert!(backups.join(a3).is_file(), "a3 kept");
    assert!(backups.join(a4).is_file(), "unrecorded a4 untouched");
    assert!(backups.join(a1).is_dir(), "directory a1 untouched");
    assert!(
        backups.join("my-manual.owbackup").is_file(),
        "manual untouched"
    );
    assert!(backups.join("sub").join(a2).is_file(), "subdir untouched");
    assert!(root.join("other").join(a2).is_file(), "other untouched");
    assert!(backups.join(lowercase).is_file(), "lowercase untouched");
    assert_eq!(sched.scheduled_archives.len(), 1);

    // 5. End-to-end BackupManager scheduled tick, retry backoff, and BackupInspection / BackupArchiveInfo DTOs.
    let mgr_tmp = TempDir::new().expect("mgr tempdir");
    let data_dir = mgr_tmp.path().join("data");
    let dest_dir = mgr_tmp.path().join("auto_backups");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&dest_dir).unwrap();
    fs::write(
        data_dir.join(AppIdentity::openwhisper().settings_file),
        r#"{"ui_theme":"dark"}"#,
    )
    .unwrap();
    let db = Database::open(data_dir.join(AppIdentity::openwhisper().database_file)).unwrap();
    let dict = DictionaryRepository::new(db.clone());
    dict.add(NewDictionaryTerm {
        phrase: "OpenWhisper".to_owned(),
        replacement: "OpenWhisper".to_owned(),
        ..Default::default()
    })
    .unwrap();

    let gate = BackupLockGate::new();
    let mut manager = BackupManager::new(&data_dir, gate);
    assert!(
        manager
            .set_schedule(BackupFrequency::Daily, 0, dest_dir.clone())
            .is_err()
    );
    manager
        .set_schedule(BackupFrequency::Daily, 2, dest_dir.clone())
        .expect("set schedule");

    let mut opts = BackupCreateOptions::new(&data_dir);
    opts.database = Some(db.clone());
    let t0 = Utc.with_ymd_and_hms(2026, 10, 1, 12, 0, 0).unwrap();
    let tick1 = manager
        .run_scheduled_tick(&opts, t0)
        .expect("tick 1")
        .expect("due");
    assert_eq!(tick1.inspection.dictionary_count, 1);
    assert!(tick1.inspection.checksum_valid);
    assert!(BackupSchedule::is_auto_backup_name(
        &tick1.inspection.file_name
    ));
    assert_eq!(tick1.inspection.size_bytes, tick1.inspection.archive_bytes);
    assert!(!tick1.inspection.sanitizer_notes.is_empty());

    // Verify camelCase JSON serialization on both BackupInspection and BackupArchiveInfo DTO!
    let insp_json = serde_json::to_value(&tick1.inspection).expect("serialize inspection");
    assert!(
        insp_json["fileName"]
            .as_str()
            .unwrap()
            .ends_with(".owbackup")
    );
    assert_eq!(insp_json["dictionaryCount"], json!(1));
    assert_eq!(insp_json["checksumValid"], json!(true));
    assert!(insp_json["sizeBytes"].as_u64().unwrap() > 0);
    assert!(insp_json["sanitizerNotes"].as_array().unwrap().len() >= 2);

    let dto = tick1.inspection.to_archive_info();
    let dto_json = serde_json::to_value(&dto).expect("serialize BackupArchiveInfo");
    assert_eq!(dto_json["format"], json!("owbackup"));
    assert_eq!(dto_json["fileName"], insp_json["fileName"]);
    assert_eq!(dto_json["dictionaryCount"], json!(1));
    assert_eq!(dto_json["checksumValid"], json!(true));
    assert_eq!(dto_json["sizeBytes"], insp_json["sizeBytes"]);
    assert_eq!(dto_json["sanitizerNotes"], insp_json["sanitizerNotes"]);

    // Python checks for an unplugged drive again on the next minute tick.
    assert!(
        manager
            .run_scheduled_tick(&opts, t0 + Duration::hours(1))
            .expect("not due")
            .is_none()
    );
    fs::remove_dir_all(&dest_dir).unwrap();
    let t_fail = t0 + Duration::days(1);
    let err = manager
        .run_scheduled_tick(&opts, t_fail)
        .expect_err("missing dest fails");
    assert!(err.to_string().contains("destination folder"));
    assert_eq!(manager.retry_after(), None);
    fs::create_dir_all(&dest_dir).unwrap();
    let busy = manager
        .gate()
        .try_acquire_activity(ow_db::GateActivity::Dictation)
        .unwrap();
    assert!(
        manager
            .run_scheduled_tick(&opts, t_fail + Duration::minutes(1))
            .unwrap()
            .is_none()
    );
    assert_eq!(manager.retry_after(), None);
    drop(busy);

    // A failure after starting an archive backs off for 600s from completion.
    let before = t_fail + Duration::minutes(2);
    let finished = before + Duration::minutes(3);
    let clock = std::cell::Cell::new(before);
    opts.cancel = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        true,
    )));
    assert!(matches!(
        manager.run_scheduled_tick_with_clock(&opts, || clock.replace(finished)),
        Err(ow_db::BackupError::Canceled)
    ));
    opts.cancel = None;
    let retry_at = finished + Duration::seconds(600);
    assert_eq!(manager.retry_after(), Some(retry_at));
    assert_eq!(
        manager.snapshot(finished).next_backup_at,
        Some(retry_at.timestamp() as f64)
    );
    assert!(
        manager
            .run_scheduled_tick(&opts, retry_at - Duration::seconds(1))
            .unwrap()
            .is_none()
    );
    clock.set(retry_at);
    let saved_at = retry_at + Duration::minutes(2);
    assert!(
        manager
            .run_scheduled_tick_with_clock(&opts, || clock.replace(saved_at))
            .unwrap()
            .is_some()
    );
    assert_eq!(manager.schedule().last_auto_at, Some(saved_at));
    assert_eq!(manager.retry_after(), None);

    // Confirming replacement of an auto archive through the manual chooser
    // makes that path a manual backup, exempt from later retention passes.
    let replaced = manager
        .schedule()
        .last_backup
        .as_ref()
        .unwrap()
        .path
        .clone();
    manager.create_manual_backup(&replaced, &opts).unwrap();
    assert!(!manager.schedule().scheduled_archives.contains(&replaced));
    assert!(replaced.is_file());

    // Legacy .fvbackup inspection still produces `format: "fvbackup"`.
    let mut fv_opts = BackupCreateOptions::new(&data_dir);
    fv_opts.database = Some(db.clone());
    fv_opts.identity = AppIdentity::fiorivoce_legacy();
    fs::write(
        data_dir.join(AppIdentity::fiorivoce_legacy().settings_file),
        r#"{"ui_theme":"dark"}"#,
    )
    .unwrap();
    let fv_path = dest_dir.join("legacy.fvbackup");
    let fv_insp = ow_db::backup::create_backup(&fv_path, &fv_opts).expect("create fvbackup");
    assert!(fv_insp.legacy_format);
    assert_eq!(fv_insp.to_archive_info().format, "fvbackup");

    db.close().unwrap();
}

#[test]
fn services_database_fixtures_and_remigration_golden_vectors() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Fresh schema opens cleanly, enables WAL + foreign keys, creates all core & FTS5 tables.
    let fresh_path = tmp.path().join("fresh.db");
    {
        let db = Database::open(&fresh_path).expect("open fresh");
        let tables: BTreeSet<String> = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                let mut set = BTreeSet::new();
                for r in rows {
                    set.insert(r?);
                }
                Ok(set)
            })
            .expect("list tables");
        for required in [
            "transcription_history",
            "transcription_history_fts",
            "record_annotations",
            "dictation_stats",
            "dictionary_terms",
            "snippets",
            "cleanup_rules",
            "app_styles",
            "meetings",
            "meeting_speakers",
            "meeting_segments",
            "meeting_segments_fts",
            "meeting_insights",
            "meeting_cards",
            "meeting_questions",
        ] {
            assert!(
                tables.contains(required),
                "fresh DB missing table {required}"
            );
        }
        db.close().unwrap();
    }

    // 2. Legacy v5 fixture from tools/parity/cases/services.database.py::_write_v5.
    let v5_path = tmp.path().join("schema_v5.db");
    {
        let conn = Connection::open(&v5_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER PRIMARY KEY);
            INSERT INTO schema_version(version) VALUES (5);
            CREATE TABLE transcription_history (
                id TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                model TEXT NOT NULL,
                audio_file TEXT,
                transcription_time REAL,
                audio_duration REAL,
                file_size INTEGER
            );
            CREATE INDEX idx_history_timestamp ON transcription_history (timestamp);
            INSERT INTO transcription_history VALUES ('v5-a', 'first entry',
                '2025-03-01T09:15:00', 'local_whisper', 'recording_1.wav', 1.5, 3.25, 48000);
            INSERT INTO transcription_history VALUES ('v5-b', 'second entry',
                '2025-03-02T10:00:00+00:00', 'api_whisper', NULL, NULL, NULL, NULL);
            "#,
        )
        .unwrap();
    }
    let db5 = migrate_fixture(&v5_path).expect("migrate v5");
    let h5 = HistoryRepository::new(db5.clone());
    assert_eq!(h5.get("v5-a").unwrap().unwrap().raw_text, "first entry");
    assert_eq!(h5.get("v5-a").unwrap().unwrap().duration_ms, Some(3_250));
    assert_eq!(h5.get("v5-b").unwrap().unwrap().raw_text, "second entry");
    db5.close().unwrap();

    // 3. Legacy v16 fixture + forced re-migration idempotency (services.database.py::_write_v16).
    let v16_path = tmp.path().join("schema_v16.db");
    {
        let conn = Connection::open(&v16_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER PRIMARY KEY);
            INSERT INTO schema_version(version) VALUES (16);
            CREATE TABLE transcription_history (
                id TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                raw_text TEXT,
                timestamp TEXT NOT NULL,
                model TEXT NOT NULL,
                audio_file TEXT,
                transcription_time REAL,
                audio_duration REAL,
                file_size INTEGER,
                cleanup_provider TEXT,
                cleanup_model TEXT,
                source_name TEXT,
                title TEXT,
                origin_device_id TEXT,
                origin_device_name TEXT
            );
            INSERT INTO transcription_history (id, text, timestamp, model, source_name)
            VALUES ('old', 'kept text', '2026-10-01T09:00:00+00:00', 'base', 'Quick Record');
            "#,
        )
        .unwrap();
    }
    let db16 = migrate_fixture(&v16_path).expect("migrate v16");
    let h16 = HistoryRepository::new(db16.clone());
    assert_eq!(h16.get("old").unwrap().unwrap().raw_text, "kept text");
    db16.close().unwrap();

    // Re-open with schema_version forced back to 16: must re-migrate idempotently with zero data loss!
    {
        let conn = Connection::open(&v16_path).unwrap();
        conn.execute("UPDATE schema_version SET version = 16", [])
            .unwrap();
    }
    let db16_again = Database::open(&v16_path).expect("remigrate v16");
    let h16_again = HistoryRepository::new(db16_again.clone());
    assert_eq!(h16_again.get("old").unwrap().unwrap().raw_text, "kept text");
    db16_again.close().unwrap();

    // 4. Legacy v17 fixture + re-migration (services.database.py::_write_v17).
    let v17_path = tmp.path().join("schema_v17.db");
    {
        let conn = Connection::open(&v17_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE schema_version (version INTEGER PRIMARY KEY);
            INSERT INTO schema_version(version) VALUES (17);
            CREATE TABLE transcription_history (
                id TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                model TEXT NOT NULL,
                source_name TEXT,
                app_name TEXT,
                entry_kind TEXT,
                language TEXT
            );
            INSERT INTO transcription_history VALUES (
                'v17-a', 'hello there', '2026-10-05T10:00:00+00:00', 'parakeet',
                'Quick Record', 'Notepad', 'dictation', 'en'
            );
            CREATE TABLE dictation_stats (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                entry_id TEXT,
                timestamp TEXT NOT NULL,
                entry_kind TEXT NOT NULL,
                app_name TEXT,
                app_category TEXT,
                cleanup_level TEXT,
                spoken_words INTEGER NOT NULL,
                final_words INTEGER NOT NULL,
                words_edited INTEGER NOT NULL,
                audio_seconds REAL,
                language TEXT
            );
            INSERT INTO dictation_stats (timestamp, entry_kind, spoken_words, final_words, words_edited)
            VALUES ('2026-10-05T10:00:00', 'dictation', 4, 4, 0);
            "#,
        )
        .unwrap();
    }
    let db17 = migrate_fixture(&v17_path).expect("migrate v17");
    let s17 = StatsRepository::new(db17.clone());
    assert_eq!(s17.list(&StatsFilter::default()).unwrap().len(), 1);
    db17.close().unwrap();

    {
        let conn = Connection::open(&v17_path).unwrap();
        conn.execute("UPDATE schema_version SET version = 17", [])
            .unwrap();
    }
    let db17_again = Database::open(&v17_path).expect("remigrate v17");
    let h17_again = HistoryRepository::new(db17_again.clone());
    assert_eq!(
        h17_again.get("v17-a").unwrap().unwrap().raw_text,
        "hello there"
    );
    db17_again.close().unwrap();
}

#[test]
fn services_history_manager_golden_vectors() {
    // 1. kind_of, entry_version, ai_text, is_local_entry across _ENTRIES from services.history_manager.py.
    assert_eq!(kind_of(None, None), "file");
    assert_eq!(kind_of(Some("command"), Some("Quick Record")), "command");
    assert_eq!(kind_of(Some(""), Some("Quick Record · Email")), "dictation");
    assert_eq!(kind_of(None, Some("Quick Record")), "dictation");
    assert_eq!(kind_of(None, Some("quick record")), "file");
    assert_eq!(kind_of(None, Some("talk.mp3")), "file");
    assert_eq!(kind_of(None, Some("")), "file");

    assert_eq!(entry_version("Hello.", Some("hello"), None), "ai");
    assert_eq!(
        ai_text("Hello.", Some("hello"), None).as_deref(),
        Some("Hello.")
    );
    assert_eq!(entry_version("hello", Some("hello"), None), "");
    assert_eq!(ai_text("hello", Some("hello"), None), None);
    assert_eq!(
        entry_version("hello", Some("hello"), Some("Hello.")),
        "original"
    );
    assert_eq!(
        ai_text("hello", Some("hello"), Some("Hello.")).as_deref(),
        Some("Hello.")
    );
    assert_eq!(entry_version("hello", Some("hello"), Some("hello")), "");
    assert_eq!(ai_text("hello", Some("hello"), Some("hello")), None);
    assert_eq!(entry_version("Hello.", Some(""), Some("Hello.")), "");
    assert_eq!(entry_version("", Some("hello"), Some("")), "");

    assert!(is_local_entry(None, None));
    assert!(!is_local_entry(Some("device-1"), None));
    assert!(is_local_entry(Some(""), None));
    assert!(!is_local_entry(None, Some("devbox")));
    assert!(is_local_entry(None, Some("")));

    // 2. describe_retention cases.
    assert_eq!(describe_retention(None, None), "unlimited");
    assert_eq!(describe_retention(Some(20), None), "20 recordings");
    assert_eq!(describe_retention(None, Some(1024 * 1024 * 1024)), "1.0 GB");
    assert_eq!(
        describe_retention(Some(5), Some(250 * 1024 * 1024)),
        "5 recordings, 250.0 MB"
    );
    assert_eq!(
        describe_retention(Some(1), Some(1023)),
        "1 recording, 1023 B"
    );
    assert_eq!(describe_retention(None, Some(1536)), "1.5 KB");

    // 3. All 12 recordings_over_limit cases.
    let recs = |items: &[(&str, u64)]| -> Vec<(String, u64)> {
        items.iter().map(|&(n, s)| (n.to_owned(), s)).collect()
    };
    let names = |v: Vec<String>| v;
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            None,
            None
        )),
        Vec::<String>::new()
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            Some(2),
            None
        )),
        vec!["a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            Some(0),
            None
        )),
        vec!["c", "b", "a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            Some(5),
            None
        )),
        Vec::<String>::new()
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("d", 100), ("c", 100), ("b", 100), ("a", 100)]),
            None,
            Some(250)
        )),
        vec!["b", "a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            None,
            Some(300)
        )),
        Vec::<String>::new()
    );
    // Newest recording (index 0) is always kept by byte-cap pass even when > max_bytes.
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("b", 200), ("a", 10)]),
            None,
            Some(50)
        )),
        vec!["a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("e", 100), ("d", 100), ("c", 100), ("b", 100), ("a", 100)]),
            Some(3),
            Some(1000)
        )),
        vec!["b", "a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("e", 100), ("d", 100), ("c", 100), ("b", 100), ("a", 100)]),
            Some(4),
            Some(150)
        )),
        vec!["d", "c", "b", "a"]
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 0), ("b", 0), ("a", 500)]),
            None,
            Some(0)
        )),
        vec!["a"]
    );
    assert_eq!(
        names(recordings_over_limit(&[], Some(3), Some(10))),
        Vec::<String>::new()
    );
    assert_eq!(
        names(recordings_over_limit(
            &recs(&[("c", 100), ("b", 100), ("a", 100)]),
            Some(-1),
            None
        )),
        vec!["c", "b", "a"]
    );

    // 4. All 8 use_version cases (never swaps fields; rejects unknown versions & non-local rows).
    let to_orig = apply_version_switch(
        "Hello, world.",
        Some("hello world um"),
        Some("Hello, world."),
        true,
        "original",
    )
    .unwrap()
    .unwrap();
    assert_eq!(to_orig.text, "hello world um");
    assert_eq!(to_orig.cleaned_text.as_deref(), Some("Hello, world."));
    assert!(to_orig.edited);

    let to_ai = apply_version_switch(
        "hello world um",
        Some("hello world um"),
        Some("Hello, world."),
        true,
        "ai",
    )
    .unwrap()
    .unwrap();
    assert_eq!(to_ai.text, "Hello, world.");
    assert!(to_ai.edited);

    let already_ai = apply_version_switch(
        "Hello, world.",
        Some("hello world um"),
        Some("Hello, world."),
        true,
        "ai",
    )
    .unwrap()
    .unwrap();
    assert!(!already_ai.edited);

    // Backfills cleaned_text from text when switching an older row (cleaned_text=None) to original.
    let legacy_orig = apply_version_switch(
        "Cleaned long ago.",
        Some("cleaned long ago"),
        None,
        true,
        "original",
    )
    .unwrap()
    .unwrap();
    assert_eq!(legacy_orig.text, "cleaned long ago");
    assert_eq!(
        legacy_orig.cleaned_text.as_deref(),
        Some("Cleaned long ago.")
    );
    assert!(legacy_orig.edited);

    assert!(
        apply_version_switch("as heard", None, None, true, "original")
            .unwrap()
            .is_none()
    );
    assert!(
        apply_version_switch("Theirs.", Some("theirs"), None, false, "original")
            .unwrap()
            .is_none()
    );
    assert!(apply_version_switch("plain", Some("plain"), None, true, "raw").is_err());
    assert!(apply_version_switch("Hello.", Some("hello"), Some("Hello."), true, "AI").is_err());

    // 5. search_history_entries SQLite LIKE escaping cases (100%, 100_, a\b, \, _final, café, empty).
    let db = Database::in_memory().expect("db");
    let repo = HistoryRepository::new(db);
    let seed = [
        (
            "entry-old",
            "um ordinary notes",
            Some("ordinary notes"),
            "2026-01-01T00:00:00Z",
            Some("Quick Record"),
            None,
            Some("Slack"),
            None,
        ),
        (
            "entry-mid",
            "literal 100% result",
            None,
            "2026-02-01T00:00:00Z",
            None,
            Some("Budget review"),
            None,
            Some(r#"{"origin_device_name":"Laptop"}"#),
        ),
        (
            "entry-new",
            "another 100% result",
            None,
            "2026-03-01T00:00:00Z",
            None,
            None,
            Some("Outlook"),
            None,
        ),
        (
            "entry-slash",
            r"path a\b and 100x",
            None,
            "2026-03-02T00:00:00Z",
            Some("talk_final.mp3"),
            None,
            None,
            None,
        ),
        (
            "entry-accent",
            "Café Éclair",
            None,
            "2026-03-03T00:00:00Z",
            None,
            None,
            None,
            None,
        ),
    ];
    for (id, raw, cleaned, ts, src, title, app, meta) in seed {
        repo.insert(NewHistoryEntry {
            id: Some(id.to_owned()),
            raw_text: raw.to_owned(),
            cleaned_text: cleaned.map(str::to_owned),
            created_at: Some(
                chrono::DateTime::parse_from_rfc3339(ts)
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            source: src.map(str::to_owned),
            title: title.map(str::to_owned),
            app_name: app.map(str::to_owned),
            metadata_json: meta.map(str::to_owned),
            ..Default::default()
        })
        .expect("seed row");
    }

    let ids = |q: &str, lim: Option<usize>| -> Vec<String> {
        repo.search_substring(q, lim)
            .expect("search_substring")
            .into_iter()
            .map(|e| e.id)
            .collect()
    };

    assert_eq!(ids("100%", Some(1)), vec!["entry-new"]);
    assert_eq!(ids("100%", Some(10)), vec!["entry-new", "entry-mid"]);
    assert_eq!(ids("100_", Some(10)), Vec::<String>::new()); // `_` is literal, NOT wildcard!
    assert_eq!(
        ids("100", None),
        vec!["entry-slash", "entry-new", "entry-mid"]
    );
    assert_eq!(ids("  LITERAL  ", None), vec!["entry-mid"]);
    assert_eq!(ids(r"a\b", None), vec!["entry-slash"]);
    assert_eq!(ids(r"\", None), vec!["entry-slash"]);
    assert_eq!(ids("_final", None), vec!["entry-slash"]);
    assert_eq!(ids("2026-02", None), vec!["entry-mid"]);
    assert_eq!(ids("budget", None), vec!["entry-mid"]);
    assert_eq!(ids("laptop", None), vec!["entry-mid"]);
    assert_eq!(ids("slack", None), vec!["entry-old"]);
    assert_eq!(ids("UM ORD", None), vec!["entry-old"]);
    assert_eq!(ids("quick record", None), vec!["entry-old"]);
    assert_eq!(ids("café", None), vec!["entry-accent"]);
    assert_eq!(
        ids("   ", Some(3)),
        vec!["entry-accent", "entry-slash", "entry-new"]
    );
    assert_eq!(ids("", Some(0)).len(), 5);
    assert_eq!(ids("%", None), vec!["entry-new", "entry-mid"]); // `%` is literal, NOT wildcard!
}

#[test]
fn services_models_preview_text_and_history_context_golden_vectors() {
    use ow_db::{history_context, preview_text_opt};

    let words = vec!["word"; 30].join(" ");
    let padded_words = format!(" {words} ");
    let x100 = "x".repeat(100);
    let x101 = "x".repeat(101);
    let x99_yz = format!("{} yz", "x".repeat(99));
    let x100_yz = format!("{} yz", "x".repeat(100));
    let x98_y_z = format!("{} y z", "x".repeat(98));
    let e101 = "é".repeat(101);
    let emoji_split = format!("{} {}", "\u{1F600}".repeat(60), "\u{1F600}".repeat(60));
    let cjk = "我喜欢你".repeat(30);
    let nbsp = "a\u{00a0}".repeat(60);
    let tab_space = "a\tb ".repeat(30);
    let x100_space = format!("{} ", "x".repeat(100));
    let lead_spaces_y120 = format!("   {}", "y".repeat(120));

    let expected_words_prefix = format!("{}...", vec!["word"; 20].join(" "));
    let expected_tab_prefix = {
        let p: String = tab_space.trim().chars().take(100).collect();
        let cut = p.rfind(' ').unwrap();
        format!("{}...", &p[..cut])
    };

    // Exact 20 preview_text cases from tools/parity/cases/services.models.py
    let preview_cases: Vec<(Option<&str>, String)> = vec![
        (None, "Empty transcript".to_owned()),
        (Some(""), "Empty transcript".to_owned()),
        (Some("   "), "Empty transcript".to_owned()),
        (Some("\n\t "), "Empty transcript".to_owned()),
        (Some("short"), "short".to_owned()),
        (Some("  padded  "), "padded".to_owned()),
        (Some(&x100), x100.clone()),
        (Some(&x101), format!("{x100}...")),
        (Some(&x99_yz), format!("{}...", "x".repeat(99))),
        (Some(&x100_yz), format!("{x100}...")),
        (Some(&x98_y_z), format!("{}...", "x".repeat(98))),
        (Some(&words), expected_words_prefix.clone()),
        (Some(&padded_words), expected_words_prefix),
        (Some(&e101), format!("{}...", "é".repeat(100))),
        (Some(&emoji_split), format!("{}...", "\u{1F600}".repeat(60))),
        (Some(&cjk), format!("{}...", "我喜欢你".repeat(25))),
        (Some(&nbsp), format!("{}...", "a\u{00a0}".repeat(50))),
        (Some(&tab_space), expected_tab_prefix),
        (Some(&x100_space), x100.clone()),
        (Some(&lead_spaces_y120), format!("{}...", "y".repeat(100))),
    ];
    for (idx, (input, expected)) in preview_cases.iter().enumerate() {
        assert_eq!(
            preview_text_opt(*input),
            *expected,
            "preview_text case #{idx} failed"
        );
    }

    // Exact 5 history_context cases from tools/parity/cases/services.models.py
    let ctx_cases = [
        (json!({}), json!({})),
        (
            json!({"app_name": "Outlook", "language": null}),
            json!({"app_name": "Outlook"}),
        ),
        (
            json!({
                "app_id": "a", "app_name": "b", "app_category": "c",
                "cleanup_level": "d", "entry_kind": "e", "cleaned_text": "f",
                "language": "g"
            }),
            json!({
                "app_id": "a", "app_name": "b", "app_category": "c",
                "cleanup_level": "d", "entry_kind": "e", "cleaned_text": "f",
                "language": "g"
            }),
        ),
        (json!({"window_title": "Inbox"}), json!({})),
        (
            json!({"zeta": 1, "alpha": 2, "app_name": "x"}),
            json!({"app_name": "x"}),
        ),
    ];
    for (input, expected) in ctx_cases {
        let filtered = history_context(input.as_object().unwrap());
        assert_eq!(Value::Object(filtered), expected);
    }
}

#[test]
fn meeting_persist_repository_helpers_and_search_golden_vectors() {
    use ow_db::{
        LiveSegmentRef, NewMeeting, NewMeetingSegment, OfflineTranscriptSegment, content_summary,
        interval_iou, match_live_to_offline, remap_state_evidence,
    };

    // 1. interval_iou: all 11 cases from tools/parity/cases/meeting.persist.repository.py
    let iou_cases = [
        (0.0, 10.0, 5.0, 15.0, 5.0 / 15.0),
        (0.0, 5.0, 5.0, 10.0, 0.0),
        (2.0, 2.0, 2.0, 2.0, 0.0),
        (0.0, 2.0, 0.1, 2.1, 1.9 / 2.1),
        (5.0, 1.0, 0.0, 10.0, 0.0),
        (0.0, 10.0, 0.0, 10.0, 1.0),
        (1.0, 3.0, 2.0, 8.0, 1.0 / 7.0),
        (0.0, 1.0, 2.0, 3.0, 0.0),
        (-1.5, 1.5, 0.0, 2.25, 1.5 / 3.75),
        (0.0, 10.0, 2.0, 4.0, 0.2),
        (0.1, 0.2, 0.15, 0.3, 0.05 / 0.2),
    ];
    for (a0, a1, b0, b1, expected) in iou_cases {
        let got = interval_iou(a0, a1, b0, b1);
        assert!(
            (got - expected).abs() < 1e-12,
            "interval_iou({a0},{a1},{b0},{b1}) = {got}, expected {expected}"
        );
    }

    let mk_old =
        |id: &str, start: f64, end: f64, ch: &str, spk: Option<&str>, src: &str, pinned: bool| {
            LiveSegmentRef {
                id: id.to_owned(),
                start_s: start,
                end_s: end,
                pinned,
                speaker_participant_id: spk.map(str::to_owned),
                speaker_source: src.to_owned(),
                channel: ch.to_owned(),
            }
        };
    let mk_seg =
        |id: &str, start: f64, end: f64, ch: &str, spk: Option<&str>, src: &str, pinned: bool| {
            OfflineTranscriptSegment {
                segment_id: id.to_owned(),
                meeting_id: "m_1".to_owned(),
                chunk_id: None,
                channel: ch.to_owned(),
                start_s: start,
                end_s: end,
                text: id.to_owned(),
                speaker_participant_id: spk.map(str::to_owned),
                speaker_source: src.to_owned(),
                speaker_pinned: pinned,
            }
        };

    let old_set = vec![
        mk_old("sg_old1", 0.0, 2.0, "mic", Some("p_me"), "human", true),
        mk_old("sg_old2", 2.0, 4.0, "mic", None, "channel", false),
        mk_old(
            "sg_old3",
            4.0,
            6.0,
            "loopback",
            Some("p_live"),
            "diarizer",
            false,
        ),
        mk_old(
            "sg_old4",
            6.0,
            8.0,
            "loopback",
            Some("p_live"),
            "diarizer",
            false,
        ),
        mk_old("sg_pin", 50.0, 52.0, "mic", Some("p_me"), "human", true),
    ];
    let new_template = vec![
        mk_seg("sg_new1", 0.1, 2.1, "mic", None, "channel", false),
        mk_seg("sg_new2", 2.1, 4.1, "mic", None, "channel", false),
        mk_seg(
            "sg_new3",
            4.0,
            6.0,
            "loopback",
            Some("p_offline"),
            "diarizer",
            false,
        ),
        mk_seg("sg_new4", 6.0, 8.0, "loopback", None, "channel", false),
        mk_seg("sg_new5", 3.0, 5.0, "mic", None, "channel", false),
    ];

    // 2. match_live_to_offline: all 8 cases
    let mut new1 = new_template.clone();
    let m1 = match_live_to_offline(&old_set, &mut new1);
    assert_eq!(
        m1.id_map,
        vec![
            ("sg_old4".to_owned(), "sg_new4".to_owned()),
            ("sg_old3".to_owned(), "sg_new3".to_owned()),
            ("sg_old2".to_owned(), "sg_new2".to_owned()),
            ("sg_old1".to_owned(), "sg_new1".to_owned()),
        ]
    );
    assert_eq!(
        m1.used_old,
        vec!["sg_old1", "sg_old2", "sg_old3", "sg_old4"]
    );
    assert_eq!(new1[0].speaker_participant_id.as_deref(), Some("p_me"));
    assert!(new1[0].speaker_pinned);
    assert_eq!(new1[2].speaker_participant_id.as_deref(), Some("p_offline"));
    assert!(!new1[2].speaker_pinned);
    assert_eq!(new1[3].speaker_participant_id.as_deref(), Some("p_live"));
    assert_eq!(new1[3].speaker_source, "diarizer");

    // Empty inputs
    assert!(match_live_to_offline(&old_set, &mut []).id_map.is_empty());
    let mut new_empty = new_template.clone();
    assert!(match_live_to_offline(&[], &mut new_empty).id_map.is_empty());

    // Ties: two old rows equally over one new row -> later old row wins
    let mut tie_new = vec![mk_seg("sg_n", 0.0, 2.0, "mic", None, "channel", false)];
    let tie_match = match_live_to_offline(
        &[
            mk_old("sg_a", 0.0, 2.0, "mic", None, "channel", false),
            mk_old("sg_b", 0.0, 2.0, "mic", None, "channel", false),
        ],
        &mut tie_new,
    );
    assert_eq!(
        tie_match.id_map,
        vec![("sg_b".to_owned(), "sg_n".to_owned())]
    );

    // Python sorts (IoU, old index, new index) in reverse, so the later tie wins.
    let mut two_new = vec![
        mk_seg("sg_n1", 0.0, 2.0, "mic", None, "channel", false),
        mk_seg("sg_n2", 0.0, 2.0, "mic", None, "channel", false),
    ];
    let claim = match_live_to_offline(
        &[mk_old(
            "sg_a",
            0.0,
            2.0,
            "mic",
            Some("p_a"),
            "channel",
            false,
        )],
        &mut two_new,
    );
    assert_eq!(claim.id_map, vec![("sg_a".to_owned(), "sg_n2".to_owned())]);
    assert_eq!(two_new[1].speaker_participant_id.as_deref(), Some("p_a"));
    assert_eq!(two_new[0].speaker_participant_id, None);

    // Unpinned live label fills only unlabeled offline row (including empty string "")
    let mut unpinned_new = vec![
        mk_seg("sg_n1", 0.0, 2.0, "mic", Some(""), "channel", false),
        mk_seg("sg_n2", 2.0, 4.0, "mic", Some("p_off"), "channel", false),
    ];
    let _ = match_live_to_offline(
        &[
            mk_old("sg_a", 0.0, 2.0, "mic", Some("p_live"), "diarizer", false),
            mk_old("sg_b", 2.0, 4.0, "mic", Some(""), "diarizer", false),
        ],
        &mut unpinned_new,
    );
    assert_eq!(
        unpinned_new[0].speaker_participant_id.as_deref(),
        Some("p_live")
    );
    assert_eq!(
        unpinned_new[1].speaker_participant_id.as_deref(),
        Some("p_off")
    );

    // Below MIN_MATCH_IOU (0.25) -> nothing pairs
    let mut low1 = vec![mk_seg("sg_n", 1.6, 4.0, "mic", None, "channel", false)];
    assert!(
        match_live_to_offline(
            &[mk_old("sg_a", 0.0, 2.0, "mic", None, "channel", false)],
            &mut low1,
        )
        .id_map
        .is_empty()
    );
    let mut low2 = vec![mk_seg("sg_n", 1.5, 3.5, "mic", None, "channel", false)];
    assert!(
        match_live_to_offline(
            &[mk_old("sg_a", 0.0, 2.0, "mic", None, "channel", false)],
            &mut low2,
        )
        .id_map
        .is_empty()
    );

    // 3. remap_state_evidence: all 8 cases
    let mut state = json!({
        "meeting_id": "m_1",
        "cards": {
            "key_points": [
                {"id": "it_human", "text": "kept", "status": "edited", "pinned": false,
                 "evidence": ["sg_old1", "sg_gone", "sg_old1", 7, "not_sg"],
                 "citation_check": {"ok": true}},
                {"id": "it_agent", "text": "stale", "status": "proposed", "evidence": ["sg_old2"]},
                "junk",
            ],
            "decisions": [{"id": "it_pin", "evidence": ["sg_pin"]}],
            "risks": "not a list",
            "user_notes": [], "action_items": [], "timeline": [],
            "unknown_card": [{"id": "it_x", "evidence": ["sg_old1"]}],
        },
        "questions": [
            {"id": "q_1", "evidence": ["sg_old3", "sg_old4"]},
            "junk",
            {"id": "q_2"},
        ],
        "live_highlights": [
            {"label": "Decision", "segment_id": "sg_old1"},
            {"label": "Risk", "segment_id": "sg_gone"},
            {"label": "Other", "segment_id": null},
        ],
        "rolling_summary_evidence": ["sg_old2", "sg_old1", "sg_old2"],
    });
    let retained: BTreeSet<String> = ["sg_pin".to_owned()].into_iter().collect();
    remap_state_evidence(
        &mut state,
        &[
            ("sg_old1".to_owned(), "sg_new1".to_owned()),
            ("sg_old3".to_owned(), "sg_new3".to_owned()),
        ],
        &old_set,
        &new_template,
        &retained,
    );
    assert_eq!(
        state["cards"]["key_points"][0]["evidence"],
        json!(["sg_new1"])
    );
    assert_eq!(state["cards"]["key_points"][0]["citation_check"], json!({}));
    // sg_old2 has two qualifying overlaps (sg_new2 and sg_new5) and no
    // explicit mapping. Python discards the ambiguous reference.
    assert_eq!(state["cards"]["key_points"][1]["evidence"], json!([]));
    assert_eq!(
        state["cards"]["decisions"][0]["evidence"],
        json!(["sg_pin"])
    );
    // Unknown card untouched!
    assert_eq!(
        state["cards"]["unknown_card"][0]["evidence"],
        json!(["sg_old1"])
    );
    assert_eq!(
        state["questions"][0]["evidence"],
        json!(["sg_new3", "sg_new4"])
    );
    assert_eq!(
        state["live_highlights"],
        json!([
            {"label": "Decision", "segment_id": "sg_new1"}
        ])
    );
    assert_eq!(state["rolling_summary_evidence"], json!(["sg_new1"]));

    // Ambiguous (two equal new rows) -> dropped
    let mut ambig = json!({"rolling_summary_evidence": ["sg_a"]});
    remap_state_evidence(
        &mut ambig,
        &[],
        &[mk_old("sg_a", 0.0, 2.0, "mic", None, "channel", false)],
        &[
            mk_seg("sg_n1", 0.0, 2.0, "mic", None, "channel", false),
            mk_seg("sg_n2", 0.0, 2.0, "mic", None, "channel", false),
        ],
        &BTreeSet::new(),
    );
    assert_eq!(ambig["rolling_summary_evidence"], json!([]));

    // Wrong channel -> dropped
    let mut wrong_ch = json!({"rolling_summary_evidence": ["sg_a"]});
    remap_state_evidence(
        &mut wrong_ch,
        &[],
        &[mk_old("sg_a", 0.0, 2.0, "mic", None, "channel", false)],
        &[mk_seg(
            "sg_n1", 0.0, 2.0, "loopback", None, "channel", false,
        )],
        &BTreeSet::new(),
    );
    assert_eq!(wrong_ch["rolling_summary_evidence"], json!([]));

    // Malformed state shapes don't panic
    let mut malformed = json!({"cards": null, "questions": null, "live_highlights": null, "rolling_summary_evidence": "sg_old1"});
    remap_state_evidence(
        &mut malformed,
        &[],
        &old_set,
        &new_template,
        &BTreeSet::new(),
    );
    assert_eq!(malformed["rolling_summary_evidence"], "sg_old1");

    // 4. content_summary: all 9 cases
    assert!(content_summary(0, false, 0, "").is_empty);
    assert!(!content_summary(1, false, 0, "").is_empty);
    assert_eq!(
        content_summary(0, false, 5, &"x".repeat(100)).preview,
        "x".repeat(100)
    );
    assert_eq!(
        content_summary(0, false, 5, &"x".repeat(101)).preview,
        format!("{}…", "x".repeat(100))
    );
    assert_eq!(
        content_summary(1, false, 1, &"é".repeat(120)).preview,
        format!("{}…", "é".repeat(100))
    );
    assert_eq!(
        content_summary(
            1,
            false,
            1,
            &format!("{} {}", "a".repeat(99), "b".repeat(10))
        )
        .preview,
        format!("{}…", "a".repeat(99))
    );
    assert_eq!(
        content_summary(1, false, 1, &"\u{1F600}".repeat(101)).preview,
        format!("{}…", "\u{1F600}".repeat(100))
    );

    // 5. search_filter: all 20 needles over the 10-meeting corpus
    let db = Database::in_memory().expect("db");
    let repo = MeetingsRepository::new(db);
    let dt_default = chrono::DateTime::parse_from_rfc3339("2026-01-01T09:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let dt_feb = chrono::DateTime::parse_from_rfc3339("2026-02-14T09:00:00Z")
        .unwrap()
        .with_timezone(&Utc);

    let seed = [
        ("m_percent", "100% done", "ended", dt_default, None, vec![]),
        ("m_plain", "100 percent", "ended", dt_default, None, vec![]),
        ("m_under", "a_b test", "ended", dt_default, None, vec![]),
        ("m_other", "aXb test", "ended", dt_default, None, vec![]),
        ("m_slash", "back\\slash", "ended", dt_default, None, vec![]),
        (
            "m_budget",
            "Budget Review",
            "failed",
            dt_default,
            None,
            vec![],
        ),
        ("m_ecole", "École visit", "ended", dt_default, None, vec![]),
        (
            "m_state",
            "Untitled",
            "ended",
            dt_default,
            Some(r#"{"topic": {"current": "Capacity planning"}}"#),
            vec![],
        ),
        (
            "m_transcript",
            "Sync",
            "ended",
            dt_default,
            None,
            vec!["quarterly CAPACITY planning", "x"],
        ),
        ("m_date", "Dated", "active", dt_feb, None, vec![]),
    ];
    for (id, title, status, started_at, state_json, segs) in seed {
        repo.create(NewMeeting {
            id: Some(id.to_owned()),
            title: title.to_owned(),
            status: Some(status.to_owned()),
            started_at: Some(started_at),
            state_json: state_json.map(str::to_owned),
            ..Default::default()
        })
        .expect("create meeting");
        for (i, text) in segs.into_iter().enumerate() {
            repo.add_segment(NewMeetingSegment {
                id: Some(format!("sg_{id}_{i}")),
                meeting_id: id.to_owned(),
                seq: i as i64,
                start_ms: (i as i64) * 1000,
                end_ms: ((i + 1) as i64) * 1000,
                text: text.to_owned(),
                ..Default::default()
            })
            .expect("add seg");
        }
    }

    let expected_search: &[(&str, &[&str])] = &[
        ("100%", &["m_percent"]),
        ("%", &["m_percent"]),
        ("_", &["m_under"]),
        ("a_b", &["m_under"]),
        ("back\\slash", &["m_slash"]),
        ("\\", &["m_slash"]),
        ("budget", &["m_budget"]),
        ("BUDGET", &["m_budget"]),
        ("review", &["m_budget"]),
        ("école", &[]),
        ("École", &["m_ecole"]),
        ("capacity", &["m_state", "m_transcript"]),
        ("planning", &["m_state", "m_transcript"]),
        ("2026-02", &["m_date"]),
        ("failed", &["m_budget"]),
        ("active", &["m_date"]),
        ("Sync", &["m_transcript"]),
        ("nothing matches", &[]),
        ("\"quoted\"", &[]),
        ("m_percent", &[]),
    ];
    for &(needle, exp) in expected_search {
        let got = repo.search_substring_ids(needle).expect("search");
        let exp_vec: Vec<String> = exp.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(got, exp_vec, "search_substring_ids mismatch for {needle:?}");
    }
}

#[test]
fn meeting_persist_repository_origin_sync_golden_vectors() {
    use ow_db::{MeetingOriginStore, OriginFilter, base64_encode};

    let emb = json!({"$b64": base64_encode(&(0u8..16u8).collect::<Vec<_>>())});

    let mk_session = |id: &str,
                      origin: Option<&str>,
                      origin_name: Option<&str>,
                      status: &str,
                      started: &str,
                      spool: Option<&str>| {
        json!({
            "id": id,
            "title": format!("Meeting {id}"),
            "status": status,
            "started_at": started,
            "ended_at": if status == "active" { Value::Null } else { json!(started) },
            "paused_total_s": 1.5,
            "host_token": format!("h-{id}"),
            "guest_token": format!("g-{id}"),
            "cloud_enabled": origin.is_some(),
            "asr_model": "parakeet-tdt-0.6b-v3",
            "asr_remote_json": null,
            "agent_provider": "openai",
            "agent_model": "gpt-x",
            "agent_endpoint_json": null,
            "spool_dir": spool.map(str::to_owned).unwrap_or_else(|| format!("C:/meetings/{id}")),
            "state_json": format!("{{\"title\": \"Meeting {id}\"}}"),
            "state_seq": 3,
            "app_pid": null,
            "app_heartbeat_at": null,
            "origin_device_id": origin,
            "origin_device_name": origin_name,
        })
    };

    let laptop1 = json!({
        "session": mk_session("m_laptop1", Some("dev-laptop"), Some("Kitchen laptop"), "ended", "2026-03-02T09:00:00+00:00", None),
        "chunks": [
            {"id": 3, "meeting_id": "m_laptop1", "channel": "mic", "seq": 0, "file_path": "C:/meetings/m_laptop1/mic_00000.wav", "start_s": 0.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "done", "asr_attempts": 1, "asr_error": null},
            {"id": 5, "meeting_id": "m_laptop1", "channel": "loopback", "seq": 0, "file_path": "C:/meetings/m_laptop1/loopback_00000.wav", "start_s": 20.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "pending", "asr_attempts": 0, "asr_error": null}
        ],
        "segments": [
            {"id": "sg_a1", "meeting_id": "m_laptop1", "chunk_id": 3, "channel": "mic", "start_s": 0.0, "end_s": 2.5, "text": "The budget is approved.", "speaker_participant_id": "p_me", "speaker_source": "human", "speaker_pinned": true, "embedding": emb, "created_at": "2026-03-02T09:00:05+00:00"},
            {"id": "sg_a2", "meeting_id": "m_laptop1", "chunk_id": 5, "channel": "mic", "start_s": 20.0, "end_s": 22.5, "text": "Ship it on Friday.", "speaker_participant_id": null, "speaker_source": "channel", "speaker_pinned": false, "embedding": null, "created_at": "2026-03-02T09:00:05+00:00"},
            {"id": "sg_a0", "meeting_id": "m_laptop1", "chunk_id": null, "channel": "mic", "start_s": 40.0, "end_s": 42.5, "text": "Typed note about the budget.", "speaker_participant_id": null, "speaker_source": "channel", "speaker_pinned": false, "embedding": null, "created_at": "2026-03-02T09:00:05+00:00"}
        ],
        "participants": [
            {"id": "p_me", "meeting_id": "m_laptop1", "display_name": "Ana", "kind": "me", "name_source": "human", "is_provisional": false, "created_at": "2026-03-02T09:00:00+00:00", "updated_at": "2026-03-02T09:01:00+00:00"}
        ],
        "state_items": [
            {"id": "it_1", "meeting_id": "m_laptop1", "card": "decisions", "text": "Approve the budget", "data_json": "{\"owner\": \"Ana\"}", "status": "confirmed", "author_type": "agent", "author_id": "agent-1", "pinned": true, "revision": 2, "evidence_json": "[\"sg_a1\"]", "created_at": "2026-03-02T09:02:00+00:00", "updated_at": "2026-03-02T09:03:00+00:00"}
        ],
        "questions": [
            {"id": "q_1", "meeting_id": "m_laptop1", "text": "When do we ship?", "status": "resolved", "answer_text": "Friday", "answer_source": "audio", "answer_confidence": 0.75, "suggested_answer_text": null, "suggested_confidence": null, "thread_json": "[]", "evidence_json": "[\"sg_a2\"]", "asked_at": "2026-03-02T09:04:00+00:00", "resolved_at": "2026-03-02T09:05:00+00:00", "resolved_by": "host"}
        ],
        "events": [
            {"id": 1, "meeting_id": "m_laptop1", "seq": 1, "ts": "2026-03-02T09:06:00+00:00", "actor_type": "host", "actor_id": null, "action": "add_item", "target_id": "it_1", "payload_json": "{\"op\": \"add_item\"}", "inverse_json": null}
        ]
    });
    let laptop2 = json!({
        "session": mk_session("m_laptop2", Some("dev-laptop"), None, "ended", "2026-03-03T09:00:00+00:00", None),
        "chunks": [
            {"id": 7, "meeting_id": "m_laptop2", "channel": "mic", "seq": 0, "file_path": "C:/meetings/m_laptop2/mic_00000.wav", "start_s": 0.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "failed", "asr_attempts": 1, "asr_error": "timed out"}
        ],
        "segments": [
            {"id": "sg_b1", "meeting_id": "m_laptop2", "chunk_id": 7, "channel": "mic", "start_s": 0.0, "end_s": 2.5, "text": "Second laptop meeting.", "speaker_participant_id": null, "speaker_source": "channel", "speaker_pinned": false, "embedding": null, "created_at": "2026-03-02T09:00:05+00:00"}
        ]
    });
    let desk = json!({
        "session": mk_session("m_desk", Some("dev-desk"), Some(""), "ended", "2026-03-04T09:00:00+00:00", Some(""))
    });
    let tablet = json!({
        "session": mk_session("m_tablet", Some("dev-tablet"), None, "ended", "2026-03-05T09:00:00+00:00", None)
    });
    let own = json!({
        "session": mk_session("m_own", None, None, "ended", "2026-03-01T09:00:00+00:00", None),
        "chunks": [
            {"id": 1, "meeting_id": "m_own", "channel": "mic", "seq": 0, "file_path": "C:/meetings/m_own/mic_00000.wav", "start_s": 0.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "done", "asr_attempts": 1, "asr_error": null}
        ],
        "segments": [
            {"id": "sg_own", "meeting_id": "m_own", "chunk_id": 1, "channel": "mic", "start_s": 0.0, "end_s": 2.5, "text": "Our own budget review.", "speaker_participant_id": null, "speaker_source": "channel", "speaker_pinned": false, "embedding": null, "created_at": "2026-03-02T09:00:05+00:00"}
        ]
    });
    let live = json!({
        "session": mk_session("m_live", None, None, "active", "2026-03-06T09:00:00+00:00", None),
        "chunks": [
            {"id": 2, "meeting_id": "m_live", "channel": "mic", "seq": 0, "file_path": "C:/meetings/m_live/mic_00000.wav", "start_s": 0.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "processing", "asr_attempts": 1, "asr_error": null}
        ]
    });

    let mut store = MeetingOriginStore::open_in_memory().expect("open origin store");
    for fixture in [&own, &live, &laptop1, &laptop2, &desk, &tablet] {
        store.seed_meeting(fixture).expect("seed");
    }

    // 1. export_meeting_rows
    let exported = store
        .export_meeting_rows("m_laptop1")
        .expect("export")
        .expect("present");
    assert_eq!(exported["chunks"].as_array().unwrap().len(), 2);
    assert_eq!(exported["segments"].as_array().unwrap().len(), 3);
    assert_eq!(exported["segments"][0]["embedding"], emb);
    assert!(
        store
            .export_meeting_rows("m_missing")
            .expect("missing")
            .is_none()
    );

    // 2. record_owners, rename_origin, origin_spools, count_unfinished_chunks, list_past_meeting_ids
    let owners = store.record_owners().expect("owners");
    assert_eq!(owners.len(), 3);
    assert_eq!(owners[0].origin_device_id, "dev-desk");
    assert_eq!(owners[0].origin_device_name, None);
    assert_eq!(owners[1].origin_device_id, "dev-laptop");
    assert_eq!(
        owners[1].origin_device_name.as_deref(),
        Some("Kitchen laptop")
    );
    assert_eq!(owners[1].meeting_count, 2);
    assert_eq!(owners[2].origin_device_id, "dev-tablet");

    assert_eq!(
        store
            .rename_origin("dev-laptop", "Kitchen laptop (new)")
            .expect("rename"),
        2
    );
    assert_eq!(
        store
            .rename_origin("dev-unknown", "Nobody")
            .expect("rename"),
        0
    );
    assert_eq!(
        store.origin_spools("dev-laptop").expect("spools"),
        vec![
            ("m_laptop1".to_owned(), "C:/meetings/m_laptop1".to_owned()),
            ("m_laptop2".to_owned(), "C:/meetings/m_laptop2".to_owned()),
        ]
    );
    assert!(
        store
            .origin_spools("dev-desk")
            .expect("empty spool")
            .is_empty()
    );
    assert!(
        store
            .origin_spools("dev-unknown")
            .expect("unknown")
            .is_empty()
    );

    assert_eq!(store.count_unfinished_chunks("m_laptop1").unwrap(), 1);
    assert_eq!(store.count_unfinished_chunks("m_laptop2").unwrap(), 1);
    assert_eq!(store.count_unfinished_chunks("m_own").unwrap(), 0);
    assert_eq!(store.count_unfinished_chunks("m_live").unwrap(), 1);
    assert_eq!(store.count_unfinished_chunks("m_missing").unwrap(), 0);

    assert_eq!(
        store.list_past_meeting_ids(OriginFilter::All).unwrap(),
        vec!["m_tablet", "m_desk", "m_laptop2", "m_laptop1", "m_own"]
    );
    assert_eq!(
        store
            .list_past_meeting_ids(OriginFilter::LocalOnly)
            .unwrap(),
        vec!["m_own"]
    );
    assert_eq!(
        store
            .list_past_meeting_ids(OriginFilter::Origin("dev-laptop"))
            .unwrap(),
        vec!["m_laptop2", "m_laptop1"]
    );
    assert!(
        store
            .list_past_meeting_ids(OriginFilter::Origin("dev-unknown"))
            .unwrap()
            .is_empty()
    );

    // 3. replace_meeting_rows: remaps chunk_ref, drops orphan chunk_id to NULL, syncs FTS & rolls back errors
    let mut moved_session = laptop1["session"].clone();
    moved_session["spool_dir"] = json!("D:/kept/m_laptop1");
    let moved_rows = json!({
        "chunks": [
            {"chunk_ref": 3, "meeting_id": "m_laptop1", "channel": "mic", "seq": 0, "file_path": "C:/meetings/m_laptop1/mic_00000.wav", "start_s": 0.0, "duration_s": 20.0, "sample_rate": 16000, "asr_status": "done", "asr_attempts": 1, "asr_error": null}
        ],
        "segments": [
            {"id": "sg_a1", "meeting_id": "m_laptop1", "chunk_id": 3, "channel": "mic", "start_s": 0.0, "end_s": 2.5, "text": "The budget is approved.", "speaker_participant_id": "p_me", "speaker_source": "human", "speaker_pinned": true, "embedding": emb, "created_at": "2026-03-02T09:00:05+00:00"},
            {"id": "sg_a9", "meeting_id": "m_laptop1", "chunk_id": 99, "channel": "mic", "start_s": 60.0, "end_s": 62.5, "text": "Orphan budget line.", "speaker_participant_id": null, "speaker_source": "channel", "speaker_pinned": false, "embedding": null, "created_at": "2026-03-02T09:00:05+00:00"}
        ]
    });
    store
        .replace_meeting_rows("m_laptop1", &moved_session, &moved_rows)
        .expect("replace ok");
    let after = store.export_meeting_rows("m_laptop1").unwrap().unwrap();
    assert_eq!(after["session"]["spool_dir"], "D:/kept/m_laptop1");
    let new_chunk_id = after["chunks"][0]["id"].as_i64().unwrap();
    assert_eq!(after["segments"][0]["chunk_id"], json!(new_chunk_id));
    assert!(after["segments"][1]["chunk_id"].is_null()); // orphan chunk_ref 99 -> NULL
    assert_eq!(
        store.fts_segment_ids("budget").unwrap(),
        vec!["sg_a1", "sg_a9", "sg_own"]
    );

    // Bad inputs must fail AND roll back completely, preserving `after` verbatim
    let snapshot_before_errors = store.export_meeting_rows("m_laptop1").unwrap().unwrap();
    // Missing required participant display_name
    assert!(
        store
            .replace_meeting_rows(
                "m_laptop1",
                &moved_session,
                &json!({"participants": [{"id": "p1", "meeting_id": "m_laptop1", "created_at": "x", "updated_at": "x"}]})
            )
            .is_err()
    );
    // Unknown key in segment
    assert!(
        store
            .replace_meeting_rows(
                "m_laptop1",
                &moved_session,
                &json!({"segments": [{"id": "sg_x", "bogus": 1}]})
            )
            .is_err()
    );
    // Chunk missing chunk_ref (uses id instead)
    assert!(
        store
            .replace_meeting_rows(
                "m_laptop1",
                &moved_session,
                &json!({"chunks": [{"id": 1, "channel": "mic", "seq": 0, "file_path": "f", "start_s": 0.0, "duration_s": 1.0, "sample_rate": 16000}]})
            )
            .is_err()
    );
    // Bad bool ("yes") and bad blob (raw string instead of {"$b64": ...})
    assert!(
        store
            .replace_meeting_rows(
                "m_laptop1",
                &moved_session,
                &json!({"segments": [{"id": "sg_b", "channel": "mic", "start_s": 0.0, "end_s": 1.0, "text": "x", "speaker_pinned": "yes", "created_at": "x"}]})
            )
            .is_err()
    );
    assert!(
        store
            .replace_meeting_rows(
                "m_laptop1",
                &moved_session,
                &json!({"segments": [{"id": "sg_b", "channel": "mic", "start_s": 0.0, "end_s": 1.0, "text": "x", "embedding": "AAECAw==", "created_at": "x"}]})
            )
            .is_err()
    );
    // Unknown session key & missing required started_at
    let mut bad_sess = moved_session.clone();
    bad_sess["nope"] = json!("x");
    assert!(
        store
            .replace_meeting_rows("m_laptop1", &bad_sess, &moved_rows)
            .is_err()
    );
    let mut no_started = moved_session.clone();
    no_started.as_object_mut().unwrap().remove("started_at");
    assert!(
        store
            .replace_meeting_rows("m_laptop1", &no_started, &moved_rows)
            .is_err()
    );
    assert_eq!(
        store.export_meeting_rows("m_laptop1").unwrap().unwrap(),
        snapshot_before_errors
    );
}
