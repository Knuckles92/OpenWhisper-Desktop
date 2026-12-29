use ow_platform::logs::{
    Kind::*, KnownNames, LogFilter, LogReview, ReviewOptions, ReviewStore, read_logs, save_review,
};
use std::fs;
fn line(message: &str) -> String {
    format!("2026-12-22 16:07:33,845 - INFO - services.audio.recorder - {message}\n")
}
fn review(raw: &[u8], names: KnownNames) -> LogReview {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("openwhisper.log");
    fs::write(&log, raw).unwrap();
    LogReview::open(&log, &LogFilter::default(), false, names).unwrap()
}
fn clean(message: &str) -> String {
    String::from_utf8(review(line(message).as_bytes(), KnownNames::default()).output()).unwrap()
}

#[test]
fn matches_python_file_contexts_without_hiding_the_traceback_source() {
    for (before, after) in [
        (
            r"Audio saved to C:\Users\dana\AppData\Local\OpenWhisper\recordings\recording_20261222_160651.wav at 2026-12-22 16:07:33 - 10 sample frames",
            r"Audio saved to C:\Users\[user]\AppData\Local\OpenWhisper\recordings\[file] at 2026-12-22 16:07:33 - 10 sample frames",
        ),
        (
            r"Processing uploaded audio file: D:\Acme merger\board call.mp3",
            "Processing uploaded audio file: [file]",
        ),
        (
            "Re-transcribing audio file: /home/dana/Acme merger/board call.mp3",
            "Re-transcribing audio file: /home/[user]/[file]",
        ),
        (
            "Audio preview: board call, final.mp3, 2.31 MB, 80 s",
            "Audio preview: [file], 2.31 MB, 80 s",
        ),
        (
            r"Failed: [Errno 2] No such file: 'C:\\Users\\dana\\Acme merger\\call.mp3'",
            r"Failed: [Errno 2] No such file: 'C:\\Users\\[user]\\[file]'",
        ),
        (
            "Batch file board call.mp3 failed: boom",
            "Batch file [file] failed: boom",
        ),
        (
            "Failed\n File \"/Users/dana/OpenWhisper/services/audio/recorder.py\", line 12\nRuntimeError: boom",
            "Failed\n File \"/Users/[user]/OpenWhisper/services/audio/recorder.py\", line 12\nRuntimeError: boom",
        ),
    ] {
        assert_eq!(clean(before), line(after));
    }
}

#[test]
fn learns_across_records_and_keeps_crlf() {
    let input = [
        "Kitchen iMac and Yeti Stereo came up again",
        "Remote engine client Kitchen iMac dropped after an error",
        "Pairing request from \"Dana's Mac\" at 192.168.1.20: accepted",
        "Yeti Stereo stopped delivering audio; recording continues on Realtek Array",
        "Microphone device: Blue Snowball (index 3, 48000 Hz, 1 ch)",
        "the default input stopped delivering audio; recording continues on input device 3",
    ]
    .map(line)
    .concat()
    .replace('\n', "\r\n");
    let mut r = review(input.as_bytes(), KnownNames::default());
    let p = r.preview(1);
    assert_eq!(
        (p.counts[&Computer], p.counts[&Address], p.counts[&Device]),
        (3, 1, 4)
    );
    let output = String::from_utf8(r.output()).unwrap();
    for s in [
        "Kitchen", "Dana's", "192.168", "Yeti", "Realtek", "Snowball",
    ] {
        assert!(!output.contains(s), "{output}");
    }
    assert!(output.contains(
        "the default input stopped delivering audio; recording continues on input device 3\r\n"
    ));
    assert_eq!(output.matches("\r\n").count(), 6);
}

#[test]
fn addresses_secrets_and_versions() {
    let msg = "sent to dana@example.com at 100.64.0.7 and fd7a:115c:a1e0::1, key sk-proj-abcdef0123456789, Authorization: Bearer abcdefgh12345678, listening on 127.0.0.1:8765";
    assert_eq!(
        clean(msg),
        line(
            "sent to [address] at [address] and [address], key [key], Authorization: Bearer [key], listening on 127.0.0.1:8765"
        )
    );
    assert_eq!(
        clean("desk.lan, host.group.ts.net, 01:23:45:67:89:ab, v1.2.3.4, token='abcdefgh01234'"),
        line("[address], [address], [address], v1.2.3.4, token='[key]'")
    );
}

#[test]
fn selective_reveal_overlap_and_unicode_positions() {
    let names = KnownNames {
        users: vec!["dana".into(), "info".into(), "Al".into()],
        computers: vec!["studio".into()],
        devices: vec!["Yeti".into()],
    };
    let input = [
        "🎧 Dana opened studio with the Yeti; bandanas and studios stay",
        "Re-transcribing audio file: /home/dana/notes from dana.mp3",
        "Saved recording: call with studio today.wav",
        r"info: Al read C:\Users\info\x",
    ]
    .map(line)
    .concat();
    let mut r = review(input.as_bytes(), names);
    let p = r.preview(1);
    let utf16: Vec<_> = p.text.encode_utf16().collect();
    for m in &p.marks {
        assert_eq!(
            String::from_utf16(&utf16[m.start..m.end]).unwrap(),
            m.kind.replacement()
        );
    }
    assert!(
        p.text
            .contains("🎧 [user] opened [computer] with the [device]; bandanas and studios stay")
    );
    assert!(p.text.contains(r"info: Al read C:\Users\[user]\x"));
    assert!(!p.text.contains("call with") && !p.text.contains("today"));
    r.change(ReviewOptions {
        hidden: vec![User],
        ..Default::default()
    })
    .unwrap();
    assert!(
        r.preview(2)
            .text
            .contains("Re-transcribing audio file: /home/[user]/notes from [user].mp3")
    );
}

#[test]
fn custom_words_take_priority_and_can_be_removed() {
    let mut r = review(
        line("Batch file Acme call.mp3 failed: acme").as_bytes(),
        KnownNames::default(),
    );
    let mut options = ReviewOptions {
        hidden: vec![],
        words: vec![" ACME ".into(), "".into()],
        marked_only: false,
    };
    r.change(options.clone()).unwrap();
    let p = r.preview(2);
    assert_eq!((p.counts[&Custom], p.counts[&File]), (2, 1));
    assert_eq!(
        p.text,
        line("Batch file [hidden] call.mp3 failed: [hidden]")
    );
    options.words.push("not found".into());
    assert!(r.change(options).is_err());
    assert_eq!(r.output(), p.text.as_bytes());
    r.change(ReviewOptions::default()).unwrap();
    assert_eq!(
        r.output(),
        line("Batch file [file] failed: acme").as_bytes()
    );
}

#[test]
fn review_is_a_frozen_copy_and_stale_changes_cannot_be_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("openwhisper.log");
    let old = tmp.path().join("openwhisper.log.4");
    let crash = tmp.path().join("openwhisper.crash.log");
    let raw = b"2026-12-01 09:00:00,000 - INFO - app - /home/dana/x \xff caf\xc3\xa9\r\n";
    fs::write(&log, raw).unwrap();
    fs::write(&old, line("earlier")).unwrap();
    fs::write(&crash, b"Fatal Python error: Aborted\n").unwrap();
    let mut store = ReviewStore::default();
    let filter = LogFilter {
        days: vec!["2026-12-01".into()],
        ..Default::default()
    };
    let shown = store.begin(LogReview::open(&log, &filter, true, KnownNames::default()).unwrap());
    fs::write(&log, line("unseen")).unwrap();
    assert!(!shown.text.contains("dana"));
    let (name, bytes) = store.reviewed(shown.id).unwrap();
    assert_eq!(name, "openwhisper-logs-2026-12-01.txt");
    assert!(bytes.ends_with(
        b"\r\n\n=== Crash log (openwhisper.crash.log) ===\nFatal Python error: Aborted\n"
    ));
    assert_eq!(bytes.len(), shown.bytes);
    let visible = store
        .update(
            shown.id,
            ReviewOptions {
                hidden: vec![],
                ..Default::default()
            },
        )
        .unwrap();
    assert!(store.reviewed(shown.id).is_err());
    store.close(shown.id);
    let (_, data) = store.reviewed(visible.id).unwrap();
    assert!(data.starts_with(raw));
    let out = tmp.path().join("copy.txt");
    save_review(&log, &out, &data).unwrap();
    assert_eq!(fs::read(out).unwrap(), data);
    for file in [&log, &old, &crash] {
        assert!(save_review(&log, file, &data).is_err());
    }
    let alias = tmp.path().join("alias.txt");
    if fs::hard_link(&log, &alias).is_ok() {
        assert!(save_review(&log, &alias, &data).is_err());
    }
    assert_eq!(fs::read_to_string(log).unwrap(), line("unseen"));
    store.close(visible.id);
    assert!(store.reviewed(visible.id).is_err());
}

#[test]
fn day_filters_warning_counts_and_oversize_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("openwhisper.log");
    let warning = line("warning")
        .replace("INFO", "WARNING")
        .replace("12-22", "12-21");
    let error = line("critical\ntrace back")
        .replace("INFO", "CRITICAL")
        .replace("12-22", "12-21");
    let latest = line(&"x".repeat(560000));
    let text = format!("{warning}{error}{latest}");
    fs::write(&log, &text).unwrap();
    let mut filter = LogFilter {
        day: "latest".into(),
        ..Default::default()
    };
    let p = read_logs(&log, &filter);
    assert_eq!(
        (
            p.matched,
            p.days.len(),
            p.days[1].warnings,
            p.days[1].errors
        ),
        (1, 2, 1, 1)
    );
    assert!(p.truncated && p.records[0].raw.len() <= 512 * 1024);
    filter.day.clear();
    filter.days = vec!["2026-12-21".into(), "2026-12-22".into()];
    let mut review = LogReview::open(&log, &filter, false, KnownNames::default()).unwrap();
    let p = review.preview(1);
    assert!(p.truncated && p.text.len() <= 400000);
    assert_eq!(review.output(), text.as_bytes());
    filter.level = "warnings_only".into();
    assert_eq!(read_logs(&log, &filter).bytes, warning.len());
    filter.level = "warnings".into();
    assert_eq!(read_logs(&log, &filter).matched, 2);
    filter.search = "TRACE BACK".into();
    assert_eq!(read_logs(&log, &filter).bytes, error.len());
}

#[test]
#[ignore = "needs OW_QT_SOURCE and OW_QT_PYTHON"]
fn scan_matches_current_python_on_the_same_records() {
    let texts = [
        "🎧 Dana used Yeti for project Acme",
        "Microphone device: Snow Ball (index 3, 48000 Hz, 1 ch)",
        "Saved recording: /Users/dana/notes from Acme today.wav",
        "Audio preview: board call, final.mp3, 2.31 MB, 80 s",
        "Pairing request from \"Kitchen PC\" at 192.168.1.20: accepted",
        "Kitchen PC and Snow Ball connected to studio.tail.ts.net",
        "Error\n  File \"/home/dana/recorder.py\", line 4\n  RuntimeError: failed",
        "Contact chef@example.org via fd7a:115c:a1e0::1 or 127.0.0.1:1234",
        "Authorization: Bearer abcdefgh12345678",
        "token=abc123456789 password: sample-secret-01",
        "Failed to save audio to D:/Acme call.mp3: file locked",
        "Model switch from Office failed",
        "0.0.0.0 10.0.0.1 01:23:45:67:89:ab",
        "Unmarked",
    ]
    .map(|s| line(s).replace('\n', "\r\n"));
    let mut r = review(
        texts.concat().as_bytes(),
        KnownNames {
            users: vec!["Dana".into()],
            devices: vec!["Yeti".into()],
            ..Default::default()
        },
    );
    let output = std::process::Command::new(std::env::var("OW_QT_PYTHON").unwrap())
        .current_dir(std::env::var("OW_QT_SOURCE").unwrap())
        .args([
            "-B",
            "-X",
            "utf8",
            "-c",
            r#"
import sys,json
from services.system.log_privacy import LogPrivacy,KnownNames,KINDS
p = LogPrivacy(json.loads(sys.argv[1]),KnownNames(users=['Dana'],devices=['Yeti']))
def check(hidden,words):
    p.set_words(words)
    return [p.redacted_text(hidden),dict(p.counts())]
print(json.dumps([check(KINDS,[]),check(['file','user'],[]),check(KINDS,['acme','chef'])]))
"#,
            &serde_json::to_string(&texts).unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for (i, options) in [
        ReviewOptions::default(),
        ReviewOptions {
            hidden: vec![File, User],
            ..Default::default()
        },
        ReviewOptions {
            words: vec!["acme".into(), "chef".into()],
            ..Default::default()
        },
    ]
    .into_iter()
    .enumerate()
    {
        r.change(options).unwrap();
        assert_eq!(String::from_utf8(r.output()).unwrap(), expected[i][0]);
        assert_eq!(
            serde_json::to_value(r.preview(0).counts).unwrap(),
            expected[i][1]
        );
    }
}

#[test]
fn full_export_outlives_the_view_limit_and_rotation_boundaries() {
    use ow_platform::logs::MAX_VIEW_RECORDS;
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("openwhisper.log");
    let old = tmp.path().join("openwhisper.log.1");
    let first = line("started").replace("12-22", "12-21");
    let new = line("new day").repeat(MAX_VIEW_RECORDS + 12);
    fs::write(old, &first).unwrap();
    fs::write(&log, format!("  continued\n{new}")).unwrap();
    let latest = LogFilter {
        day: "latest".into(),
        ..Default::default()
    };
    let page = read_logs(&log, &latest);
    assert_eq!(page.matched, MAX_VIEW_RECORDS + 12);
    assert_eq!(page.records.len(), MAX_VIEW_RECORDS);
    assert_eq!(page.bytes, new.len());
    assert_eq!(page.days[1].bytes, first.len() + "  continued\n".len());
    assert!(page.truncated);
    let review = LogReview::open(&log, &latest, false, KnownNames::default()).unwrap();
    assert_eq!(review.output(), new.as_bytes());

    let crash = format!(
        "Fatal Python error: Aborted\n{}\nlast line\n",
        "x".repeat(530000)
    );
    fs::write(log.with_extension("crash.log"), &crash).unwrap();
    let only = LogFilter {
        crash: true,
        ..Default::default()
    };
    let tail = read_logs(&log, &only);
    assert_eq!(tail.crash_text.unwrap(), "last line\n");
    assert!(tail.truncated);
    assert_eq!((tail.crash_count, tail.crash_bytes), (1, crash.len()));
    let copy = LogReview::open(&log, &only, true, KnownNames::default()).unwrap();
    assert!(copy.output().ends_with(crash.as_bytes()));
}
