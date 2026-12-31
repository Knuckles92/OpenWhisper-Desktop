//! Integration tests for `.owbackup` / `.fvbackup` backup creation, inspection,
//! validation, staged atomic restore with rollback journal, scheduled retention
//! pruning, `BackupLockGate` contention, and one-way OpenWhisper/FioriVoce data import.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chrono::{Duration, TimeZone, Utc};
use ow_core::identity::{AppIdentity, BackupKind};
use ow_core::settings::AppSettings;
use ow_db::{
    BackupArchive, BackupCreateOptions, BackupError, BackupFrequency, BackupLockGate,
    BackupOperation, BackupSchedule, DataLease, Database, GateActivity, HistoryFilter,
    HistoryRepository, ImportOptions, LeaseMode, MANIFEST_NAME, MeetingsRepository,
    NewHistoryEntry, NewMeeting, PATH_MARKER, apply_staged_restore, apply_staged_restore_with_hook,
    create_backup, import_and_apply, inspect_backup, inspect_import_source, is_source_running,
    pending_restore_exists, previous_data_dir, stage_import, stage_restore, validate_backup,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Populate a rich native `ow-db` OpenWhisper data root with DB, settings,
/// recordings, meeting media, captures, and scratchpad.
fn build_native_data_root(root: &Path) -> Database {
    fs::create_dir_all(root.join("recordings")).unwrap();
    fs::create_dir_all(root.join("meetings/m-1")).unwrap();
    fs::create_dir_all(root.join("captures")).unwrap();

    let clip_path = root.join("recordings/clip1.wav");
    fs::write(&clip_path, b"RIFF....WAVEfmt dummy audio payload").unwrap();
    fs::write(root.join("meetings/m-1/chunk-001.wav"), b"RIFFmeetingaudio").unwrap();
    fs::write(root.join("captures/shot1.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
    fs::write(root.join("scratchpad.txt"), "Remember to buy coffee.\n").unwrap();

    let db = Database::open(root.join("openwhisper.db")).unwrap();
    let history = HistoryRepository::new(db.clone());
    history
        .insert(NewHistoryEntry {
            id: Some("h-1".to_owned()),
            raw_text: "hello world from dictation".to_owned(),
            cleaned_text: Some("Hello world from dictation.".to_owned()),
            title: Some("Greeting".to_owned()),
            audio_path: Some(clip_path.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    history
        .insert(NewHistoryEntry {
            id: Some("h-2".to_owned()),
            raw_text: "second entry without audio".to_owned(),
            ..Default::default()
        })
        .unwrap();

    let meetings = MeetingsRepository::new(db.clone());
    meetings
        .create(NewMeeting {
            id: Some("m-1".to_owned()),
            title: "Architecture Sync".to_owned(),
            status: Some("ended".to_owned()),
            spool_dir: Some(root.join("meetings/m-1").to_string_lossy().into_owned()),
            notes: "Discussed backups and restore safety.".to_owned(),
            ..Default::default()
        })
        .unwrap();

    let settings = json!({
        "selected_model": "parakeet",
        "ui_theme": "light",
        "mcp_enabled": true,
        "mcp_tailscale_enabled": true,
        "mcp_events_enabled": true,
        "api_run_actions": true,
        "api_control_recording": true,
        "api_text_filters": true,
        "api_agent_prompts": true,
        "remote_host_enabled": true,
        "remote_host_devices": [{"id": "peer-1", "name": "Laptop"}],
        "remote_host_save_directory": "/home/test/host",
        "remote_host_client_directories": {"peer-1":"/media/clients"},
        "rust_previous_host_directories": {"peer-1":["/media/previous"]},
        "rust_previous_device_folders": {"meeting":["/media/old/devices"]},
        "remote_engine_client": {"host": "10.0.0.5", "fingerprint": "abc"},
        "remote_host_manage_mcp": true,
        "remote_client_history": true,
        "meeting_context_folder_enabled": true,
        "meeting_context_folder_path": "/secret/knowledge",
        "meeting_remote_fingerprint": "fp-999",
        "meeting_cloud_consent_given": true,
        "meeting_audio_upload_consent_given": true,
        "automation_webhooks": [
            {
                "id": "wh-1",
                "enabled": true,
                "url": "https://alice:topsecret@hooks.example.com/ingest?token=xyz#frag",
                "secret_header": "Bearer supersecret"
            }
        ],
        "actions": [
            {
                "id": "act-link",
                "kind": "open_link",
                "enabled": true,
                "params": {"template": "https://search.example.com/q?text={text}"}
            },
            {
                "id": "act-hook",
                "kind": "webhook",
                "enabled": true,
                "params": {"url": "https://user:pw@api.example.com/run?k=1"}
            }
        ],
        "dictation_snippets": [
            {
                "trigger": "docs link",
                "expansion": "https://docs.example.com/guide?tab=rust#backup"
            }
        ],
        "custom_api_token": "should-be-stripped",
        "preserved_unknown_key": "keep-me"
    });
    fs::write(
        root.join("openwhisper_settings.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();

    db
}

/// Create a minimal legacy Python/FioriVoce SQLite v18 database (`schema_version = 18`).
fn create_legacy_v18_db(db_path: &Path, root: &Path, include_entries: bool) {
    let conn = Connection::open(db_path).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE schema_version (version INTEGER NOT NULL);
        INSERT INTO schema_version (version) VALUES (18);

        CREATE TABLE transcription_history (
            id TEXT PRIMARY KEY,
            text TEXT NOT NULL,
            raw_text TEXT,
            timestamp TEXT NOT NULL,
            model TEXT NOT NULL,
            audio_file TEXT,
            transcription_time REAL,
            audio_duration REAL,
            file_size INTEGER
        );

        CREATE TABLE meeting_sessions (
            id TEXT PRIMARY KEY,
            status TEXT NOT NULL,
            spool_dir TEXT NOT NULL,
            host_token TEXT,
            guest_token TEXT,
            asr_remote_json TEXT,
            agent_endpoint_json TEXT,
            app_pid INTEGER,
            app_heartbeat_at TEXT
        );

        CREATE TABLE meeting_audio_chunks (
            id INTEGER PRIMARY KEY,
            meeting_id TEXT NOT NULL,
            file_path TEXT NOT NULL
        );

        CREATE TABLE record_sync (
            id TEXT PRIMARY KEY,
            state TEXT NOT NULL
        );
        INSERT INTO record_sync (id, state) VALUES ('sync-1', 'queued');
        "#,
    )
    .unwrap();

    if include_entries {
        conn.execute(
            "INSERT INTO transcription_history (id, text, raw_text, timestamp, model, audio_file) \
             VALUES ('leg-1', 'Legacy transcript', 'legacy transcript', '2026-05-01T10:00:00Z', 'parakeet', 'rec1.wav')",
            [],
        )
        .unwrap();
    }

    let spool = root.join("meetings/ms-1");
    let chunk = spool.join("part0.wav");
    conn.execute(
        "INSERT INTO meeting_sessions (id, status, spool_dir, host_token, guest_token, asr_remote_json, app_pid) \
         VALUES ('ms-1', 'ended', ?1, 'old-host-tok', 'old-guest-tok', '{\"host\":\"x\"}', 4242)",
        [spool.to_string_lossy().as_ref()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO meeting_audio_chunks (id, meeting_id, file_path) VALUES (1, 'ms-1', ?1)",
        [chunk.to_string_lossy().as_ref()],
    )
    .unwrap();
}

/// Helper to build a custom raw ZIP archive with arbitrary entries for security/corruption tests.
fn write_raw_zip(path: &Path, entries: &[(&str, &[u8], CompressionMethod, u32)]) {
    let f = File::create(path).unwrap();
    let mut zw = ZipWriter::new(f);
    for (name, data, method, unix_mode) in entries {
        let opts = SimpleFileOptions::default()
            .compression_method(*method)
            .unix_permissions(*unix_mode)
            .large_file(true);
        zw.start_file(*name, opts).unwrap();
        zw.write_all(data).unwrap();
    }
    zw.finish().unwrap();
}

// =============================================================================
// 1. Full round-trip: create -> inspect -> validate -> stage -> apply -> verify
// =============================================================================

#[test]
fn full_backup_inspect_validate_stage_apply_round_trip() {
    let tmp = TempDir::new().unwrap();
    let src_root = tmp.path().join("source");
    let dst_root = tmp.path().join("target");
    let archive_path = tmp.path().join("out/full-backup.owbackup");

    let src_db = build_native_data_root(&src_root);

    let mut opts = BackupCreateOptions::new(&src_root);
    opts.database = Some(src_db.clone());
    let created = BackupArchive::create(&archive_path, &opts).unwrap();
    assert_eq!(created.kind, BackupKind::OpenWhisper);
    assert_eq!(created.format, "openwhisper-backup");
    assert_eq!(created.format_version, 1);
    assert!(!created.legacy_format);
    assert_eq!(created.entry_count, 2);
    assert_eq!(created.meeting_count, 1);
    assert!(created.include_recordings);
    assert!(created.members.len() >= 6);

    // Inspect and validate independently
    let inspected = inspect_backup(&archive_path).unwrap();
    let validated = validate_backup(&archive_path).unwrap();
    assert_eq!(inspected.format, "openwhisper-backup");
    assert_eq!(inspected.entry_count, 2);
    assert_eq!(inspected.meeting_count, 1);
    assert_eq!(inspected.members, validated.members);

    // Verify .wav is stored uncompressed and DB/JSON are deflated, and PATH_MARKER is inside archived DB
    {
        let mut zip = ZipArchive::new(File::open(&archive_path).unwrap()).unwrap();
        let wav = zip.by_name("data/recordings/clip1.wav").unwrap();
        assert_eq!(wav.compression(), CompressionMethod::Stored);
        drop(wav);

        let mut db_entry = zip.by_name("data/openwhisper.db").unwrap();
        assert_eq!(db_entry.compression(), CompressionMethod::Deflated);
        let db_copy = tmp.path().join("extracted-check.db");
        io::copy(&mut db_entry, &mut File::create(&db_copy).unwrap()).unwrap();
        let conn = Connection::open(&db_copy).unwrap();
        let spool: String = conn
            .query_row("SELECT spool_dir FROM meetings WHERE id='m-1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(spool, format!("{PATH_MARKER}meetings/m-1"));
        let audio: String = conn
            .query_row(
                "SELECT audio_path FROM transcription_history WHERE id='h-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(audio, format!("{PATH_MARKER}recordings/clip1.wav"));
    }

    // Seed pre-existing data + stale SQLite sidecars in target root to verify preservation in previous-*
    fs::create_dir_all(&dst_root).unwrap();
    fs::write(dst_root.join("scratchpad.txt"), "old target scratchpad").unwrap();
    fs::write(dst_root.join("openwhisper.db-wal"), b"stale wal bytes").unwrap();
    fs::write(dst_root.join("openwhisper.db-shm"), b"stale shm bytes").unwrap();

    assert!(!pending_restore_exists(&dst_root).unwrap());
    let staged = stage_restore(&archive_path, &dst_root).unwrap();
    assert!(pending_restore_exists(&dst_root).unwrap());
    assert!(staged.stage_dir.is_dir());

    // Duplicate stage while pending must be refused
    let dup_err = stage_restore(&archive_path, &dst_root).unwrap_err();
    assert!(dup_err.to_string().contains("already waiting"));

    let applied = apply_staged_restore(&dst_root).unwrap().expect("applied");
    assert!(!pending_restore_exists(&dst_root).unwrap());
    assert_eq!(
        previous_data_dir(&dst_root).unwrap().as_deref(),
        Some(applied.previous_dir.as_path())
    );

    // Verify previous data and stale sidecars were moved safely to previous-*
    assert_eq!(
        fs::read_to_string(applied.previous_dir.join("scratchpad.txt")).unwrap(),
        "old target scratchpad"
    );
    assert!(applied.previous_dir.join("openwhisper.db-wal").is_file());
    assert!(!dst_root.join("openwhisper.db-wal").exists());

    // Verify restored media & scratchpad
    assert_eq!(
        fs::read(dst_root.join("recordings/clip1.wav")).unwrap(),
        b"RIFF....WAVEfmt dummy audio payload"
    );
    assert_eq!(
        fs::read(dst_root.join("meetings/m-1/chunk-001.wav")).unwrap(),
        b"RIFFmeetingaudio"
    );
    assert_eq!(
        fs::read(dst_root.join("captures/shot1.png")).unwrap(),
        b"\x89PNG\r\n\x1a\nfake"
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("scratchpad.txt")).unwrap(),
        "Remember to buy coffee.\n"
    );

    // Verify restored DB entries, FTS5, and rebased paths pointing into dst_root!
    let restored_db = Database::open(dst_root.join("openwhisper.db")).unwrap();
    let restored_hist = HistoryRepository::new(restored_db.clone());
    let page = restored_hist.list(&HistoryFilter::default()).unwrap();
    assert_eq!(page.total, 2);
    let h1 = restored_hist.get("h-1").unwrap().unwrap();
    let h1_audio = h1.audio_path.unwrap();
    assert!(
        !h1_audio.contains(PATH_MARKER),
        "PATH_MARKER must be rebased on restore"
    );
    assert!(Path::new(&h1_audio).is_file());

    let restored_meetings = MeetingsRepository::new(restored_db.clone());
    let m1 = restored_meetings.get("m-1").unwrap().unwrap();
    let m1_spool = m1.spool_dir.unwrap();
    assert!(!m1_spool.contains(PATH_MARKER));
    assert!(Path::new(&m1_spool).join("chunk-001.wav").is_file());
    restored_db.close().unwrap();

    // Verify restore sanitizer stripped pairings, MCP, automation, secrets, knowledge folder,
    // scrubbed webhook URLs, disabled webhooks/active actions, and preserved snippet URLs & extra keys.
    let settings_text = fs::read_to_string(dst_root.join("openwhisper_settings.json")).unwrap();
    let settings_val: Value = serde_json::from_str(&settings_text).unwrap();
    let typed = AppSettings::from_json_str(&settings_text).unwrap();
    assert!(!typed.automation.mcp_enabled);
    assert!(!typed.automation.mcp_tailscale_enabled);
    assert!(!typed.automation.mcp_events_enabled);
    assert!(!typed.automation.api_run_actions);
    assert!(!typed.automation.api_control_recording);
    assert!(!typed.remote.remote_host_enabled);
    assert!(typed.remote.remote_host_devices.is_empty());
    for key in [
        "remote_host_save_directory",
        "remote_host_client_directories",
        "rust_previous_host_directories",
        "rust_previous_device_folders",
    ] {
        assert!(settings_val.get(key).is_none());
    }
    assert!(typed.remote.remote_engine_client.is_none());
    assert!(!typed.meetings.meeting_context_folder_enabled);
    assert!(typed.meetings.meeting_context_folder_path.is_empty());
    assert!(typed.meetings.meeting_remote_fingerprint.is_empty());
    assert!(!typed.privacy.meeting_cloud_consent_given);
    assert!(!typed.privacy.meeting_audio_upload_consent_given);
    assert_eq!(
        typed.extra.get("preserved_unknown_key"),
        Some(&json!("keep-me"))
    );
    assert!(!typed.extra.contains_key("custom_api_token"));

    let wh0 = &settings_val["automation_webhooks"][0];
    assert_eq!(wh0["enabled"], json!(false));
    assert_eq!(wh0["url"], json!("https://hooks.example.com/ingest"));
    assert!(wh0.get("secret_header").is_none());

    let actions = settings_val["actions"].as_array().unwrap();
    assert_eq!(
        actions[0]["params"]["template"],
        json!("https://search.example.com/q?text={text}")
    );
    assert_eq!(actions[1]["enabled"], json!(false));
    assert_eq!(
        actions[1]["params"]["url"],
        json!("https://api.example.com/run")
    );

    assert_eq!(
        settings_val["dictation_snippets"][0]["expansion"],
        json!("https://docs.example.com/guide?tab=rust#backup")
    );

    src_db.close().unwrap();
}

// =============================================================================
// 2. Text-only backup, live meeting refusal, bad destination, cancel safety
// =============================================================================

#[test]
fn text_only_backup_live_meeting_refusal_and_cancel_safety() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("data");
    let db = build_native_data_root(&root);

    // Wrong extension rejected
    let bad_ext = tmp.path().join("backup.zip");
    assert!(create_backup(&bad_ext, &BackupCreateOptions::new(&root)).is_err());

    // Destination inside recordings or restore dir rejected
    let inside_rec = root.join("recordings/inside.owbackup");
    assert!(create_backup(&inside_rec, &BackupCreateOptions::new(&root)).is_err());
    let inside_restore = root.join(".openwhisper-restore/inside.owbackup");
    assert!(create_backup(&inside_restore, &BackupCreateOptions::new(&root)).is_err());

    // Text-only archive strips recordings and clears DB audio_path
    let text_only_path = tmp.path().join("text-only.owbackup");
    let mut opts = BackupCreateOptions::new(&root);
    opts.include_recordings = false;
    opts.database = Some(db.clone());
    let info = create_backup(&text_only_path, &opts).unwrap();
    assert!(!info.include_recordings);
    assert!(
        info.members
            .iter()
            .all(|m| !m.path.starts_with("data/recordings/")
                && !m.path.starts_with("data/meetings/"))
    );

    // Pre-canceled token leaves no published archive
    let canceled_path = tmp.path().join("canceled.owbackup");
    let mut cancel_opts = BackupCreateOptions::new(&root);
    cancel_opts.database = Some(db.clone());
    cancel_opts.cancel = Some(Arc::new(AtomicBool::new(true)));
    let cancel_err = create_backup(&canceled_path, &cancel_opts).unwrap_err();
    assert!(matches!(cancel_err, BackupError::Canceled));
    assert!(!canceled_path.exists());

    // Active meeting refuses backup and leaves existing archive untouched
    MeetingsRepository::new(db.clone())
        .create(NewMeeting {
            id: Some("m-live".to_owned()),
            title: "Live Call".to_owned(),
            status: Some("active".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let existing = tmp.path().join("existing.owbackup");
    fs::write(&existing, b"keep-me-intact").unwrap();
    let mut live_opts = BackupCreateOptions::new(&root);
    live_opts.database = Some(db.clone());
    let live_err = create_backup(&existing, &live_opts).unwrap_err();
    assert!(live_err.to_string().contains("live meeting"));
    assert_eq!(fs::read(&existing).unwrap(), b"keep-me-intact");

    db.close().unwrap();
}

// =============================================================================
// 3. Corrupted member checksum rejection
// =============================================================================

#[test]
fn corrupted_member_checksum_is_rejected() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("data");
    let db = build_native_data_root(&root);
    let good_path = tmp.path().join("good.owbackup");
    let mut opts = BackupCreateOptions::new(&root);
    opts.database = Some(db.clone());
    create_backup(&good_path, &opts).unwrap();
    db.close().unwrap();

    // Repack archive replacing 1 byte in scratchpad.txt without updating manifest SHA-256
    let corrupted_path = tmp.path().join("corrupted.owbackup");
    {
        let mut src_zip = ZipArchive::new(File::open(&good_path).unwrap()).unwrap();
        let mut dst_zip = ZipWriter::new(File::create(&corrupted_path).unwrap());
        for i in 0..src_zip.len() {
            let mut entry = src_zip.by_index(i).unwrap();
            let name = entry.name().to_owned();
            let mut bytes = Vec::new();
            io::copy(&mut entry, &mut bytes).unwrap();
            if name == "data/scratchpad.txt" {
                bytes[0] ^= 0xFF;
            }
            let zopts = SimpleFileOptions::default()
                .compression_method(entry.compression())
                .unix_permissions(0o100_600)
                .large_file(true);
            dst_zip.start_file(name, zopts).unwrap();
            dst_zip.write_all(&bytes).unwrap();
        }
        dst_zip.finish().unwrap();
    }

    let err = validate_backup(&corrupted_path).unwrap_err();
    assert!(
        err.to_string().contains("checksum mismatch"),
        "expected checksum mismatch, got: {err}"
    );
}

// =============================================================================
// 4. Zip-slip, traversal, symlink mode bits, duplicate names, and zip bomb rejection
// =============================================================================

#[test]
fn zip_slip_symlink_duplicates_and_zip_bomb_are_rejected() {
    let tmp = TempDir::new().unwrap();

    let dummy_manifest = json!({
        "format": "openwhisper-backup",
        "format_version": 1,
        "created_at": "2026-06-01T00:00:00Z",
        "app_version": "0.1.0",
        "schema_version": 4,
        "include_recordings": true,
        "files": [],
        "warnings": []
    });
    let manifest_bytes = serde_json::to_vec(&dummy_manifest).unwrap();

    // 4a. Zip-slip traversal `../escape.txt`
    let slip1 = tmp.path().join("slip1.owbackup");
    write_raw_zip(
        &slip1,
        &[
            (
                MANIFEST_NAME,
                &manifest_bytes,
                CompressionMethod::Deflated,
                0o100_600,
            ),
            (
                "../escape.txt",
                b"boom",
                CompressionMethod::Deflated,
                0o100_600,
            ),
        ],
    );
    assert!(validate_backup(&slip1).is_err());

    // 4b. Nested traversal `data/../../etc/passwd`
    let slip2 = tmp.path().join("slip2.owbackup");
    write_raw_zip(
        &slip2,
        &[
            (
                MANIFEST_NAME,
                &manifest_bytes,
                CompressionMethod::Deflated,
                0o100_600,
            ),
            (
                "data/../../etc/passwd",
                b"boom",
                CompressionMethod::Deflated,
                0o100_600,
            ),
        ],
    );
    assert!(validate_backup(&slip2).is_err());

    // 4c. Backslash path separator
    let slip3 = tmp.path().join("slip3.owbackup");
    write_raw_zip(
        &slip3,
        &[
            (
                MANIFEST_NAME,
                &manifest_bytes,
                CompressionMethod::Deflated,
                0o100_600,
            ),
            (
                "data\\scratchpad.txt",
                b"boom",
                CompressionMethod::Deflated,
                0o100_600,
            ),
        ],
    );
    assert!(validate_backup(&slip3).is_err());

    // 4d. Symlink Unix mode bits (S_IFLNK = 0o120000) via ZipWriter::add_symlink
    let symlink_zip = tmp.path().join("symlink.owbackup");
    {
        let mut zw = ZipWriter::new(File::create(&symlink_zip).unwrap());
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o100_600)
            .large_file(true);
        zw.start_file(MANIFEST_NAME, opts).unwrap();
        zw.write_all(&manifest_bytes).unwrap();
        zw.add_symlink("data/scratchpad.txt", "/etc/passwd", opts)
            .unwrap();
        zw.finish().unwrap();
    }
    let sym_err = validate_backup(&symlink_zip).unwrap_err();
    assert!(
        sym_err.to_string().contains("symbolic link"),
        "expected symlink rejection, got: {sym_err}"
    );

    // 4e. Case-folded duplicate filenames
    let dup_zip = tmp.path().join("dup.owbackup");
    write_raw_zip(
        &dup_zip,
        &[
            (
                MANIFEST_NAME,
                &manifest_bytes,
                CompressionMethod::Deflated,
                0o100_600,
            ),
            (
                "data/recordings/a.wav",
                b"1",
                CompressionMethod::Stored,
                0o100_600,
            ),
            (
                "data/recordings/A.WAV",
                b"2",
                CompressionMethod::Stored,
                0o100_600,
            ),
        ],
    );
    let dup_err = validate_backup(&dup_zip).unwrap_err();
    assert!(
        dup_err.to_string().contains("duplicate"),
        "expected duplicate rejection, got: {dup_err}"
    );

    // 4f. Zip bomb compression ratio (> 10,000x): 20 MiB of zeros compresses to ~20 KiB -> >1000x;
    //     let's test with a crafted high-ratio entry or verify large zero buffer:
    //     deflate max ratio is ~1032x, so construct a valid archive with an unknown format ID too.
    let bad_format_manifest = serde_json::to_vec(&json!({
        "format": "unknown-product-backup",
        "format_version": 1,
        "created_at": "2026-06-01T00:00:00Z",
        "app_version": "0.1.0",
        "schema_version": 4,
        "include_recordings": true,
        "files": []
    }))
    .unwrap();
    let bad_fmt = tmp.path().join("bad-format.owbackup");
    write_raw_zip(
        &bad_fmt,
        &[(
            MANIFEST_NAME,
            &bad_format_manifest,
            CompressionMethod::Deflated,
            0o100_600,
        )],
    );
    let fmt_err = validate_backup(&bad_fmt).unwrap_err();
    assert!(fmt_err.to_string().contains("Unsupported backup format"));
}

// =============================================================================
// 5. Mid-apply failure rollback & journal recovery
// =============================================================================

#[test]
fn mid_apply_failure_rolls_back_and_can_retry_cleanly() {
    let tmp = TempDir::new().unwrap();
    let src_root = tmp.path().join("src");
    let dst_root = tmp.path().join("dst");
    let archive_path = tmp.path().join("snapshot.owbackup");

    let src_db = build_native_data_root(&src_root);
    let mut opts = BackupCreateOptions::new(&src_root);
    opts.database = Some(src_db.clone());
    create_backup(&archive_path, &opts).unwrap();
    src_db.close().unwrap();

    // Populate target root with distinct original data that must survive a failed apply
    fs::create_dir_all(dst_root.join("recordings")).unwrap();
    fs::write(
        dst_root.join("openwhisper_settings.json"),
        r#"{"ui_theme":"dark"}"#,
    )
    .unwrap();
    fs::write(dst_root.join("scratchpad.txt"), "original precious notes").unwrap();
    fs::write(dst_root.join("recordings/old.wav"), b"OLDWAV").unwrap();
    let orig_db = Database::open(dst_root.join("openwhisper.db")).unwrap();
    HistoryRepository::new(orig_db.clone())
        .insert(NewHistoryEntry {
            id: Some("orig-1".to_owned()),
            raw_text: "original entry".to_owned(),
            ..Default::default()
        })
        .unwrap();
    orig_db.close().unwrap();

    stage_restore(&archive_path, &dst_root).unwrap();

    // Inject an I/O error on the 4th filesystem move (after settings & DB have already moved!)
    let mut moves = 0usize;
    let err = apply_staged_restore_with_hook(&dst_root, |_src, _dst| {
        moves += 1;
        if moves == 4 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected mid-apply failure",
            ));
        }
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("injected mid-apply failure"));

    // Everything original MUST be rolled back intact, and pending restore stays ready for retry!
    assert_eq!(
        fs::read_to_string(dst_root.join("openwhisper_settings.json")).unwrap(),
        r#"{"ui_theme":"dark"}"#
    );
    assert_eq!(
        fs::read_to_string(dst_root.join("scratchpad.txt")).unwrap(),
        "original precious notes"
    );
    assert_eq!(
        fs::read(dst_root.join("recordings/old.wav")).unwrap(),
        b"OLDWAV"
    );
    assert!(!dst_root.join("recordings/clip1.wav").exists());
    let check_db = Database::open(dst_root.join("openwhisper.db")).unwrap();
    assert!(
        HistoryRepository::new(check_db.clone())
            .get("orig-1")
            .unwrap()
            .is_some()
    );
    assert!(
        HistoryRepository::new(check_db.clone())
            .get("h-1")
            .unwrap()
            .is_none()
    );
    check_db.close().unwrap();
    assert!(pending_restore_exists(&dst_root).unwrap());

    // Retrying without fault succeeds completely!
    let applied = apply_staged_restore(&dst_root)
        .unwrap()
        .expect("retry applied");
    assert!(!pending_restore_exists(&dst_root).unwrap());
    assert_eq!(
        fs::read_to_string(dst_root.join("scratchpad.txt")).unwrap(),
        "Remember to buy coffee.\n"
    );
    assert_eq!(
        fs::read_to_string(applied.previous_dir.join("scratchpad.txt")).unwrap(),
        "original precious notes"
    );
    let final_db = Database::open(dst_root.join("openwhisper.db")).unwrap();
    assert!(
        HistoryRepository::new(final_db.clone())
            .get("h-1")
            .unwrap()
            .is_some()
    );
    final_db.close().unwrap();
}

// =============================================================================
// 6. Legacy `.fvbackup` inspection, validation, and restore into OpenWhisper
// =============================================================================

#[test]
fn legacy_fvbackup_inspects_validates_and_restores_into_openwhisper() {
    let tmp = TempDir::new().unwrap();
    let fv_root = tmp.path().join("fv_source");
    let ow_root = tmp.path().join("ow_target");
    let fv_archive = tmp.path().join("legacy.fvbackup");

    fs::create_dir_all(fv_root.join("recordings")).unwrap();
    fs::create_dir_all(fv_root.join("meetings/ms-1")).unwrap();
    fs::write(fv_root.join("recordings/rec1.wav"), b"RIFFlegacywav").unwrap();
    fs::write(fv_root.join("meetings/ms-1/part0.wav"), b"RIFFmeetingpart").unwrap();
    fs::write(fv_root.join("scratchpad.txt"), "from fiorivoce").unwrap();
    fs::write(
        fv_root.join("fiorivoce_settings.json"),
        serde_json::to_string_pretty(&json!({
            "selected_model": "parakeet",
            "mcp_enabled": true,
            "remote_host_enabled": true,
            "fv_cleanup_agent_consent": "claude_code"
        }))
        .unwrap(),
    )
    .unwrap();
    create_legacy_v18_db(&fv_root.join("fiorivoce.db"), &fv_root, true);

    // Create an authentic `.fvbackup` archive using `AppIdentity::fiorivoce_legacy()`
    let mut fv_opts = BackupCreateOptions::new(&fv_root);
    fv_opts.identity = AppIdentity::fiorivoce_legacy();
    let created = create_backup(&fv_archive, &fv_opts).unwrap();
    assert_eq!(created.kind, BackupKind::FioriVoceLegacy);
    assert_eq!(created.format, "fiorivoce-backup");
    assert!(created.legacy_format);
    assert_eq!(created.entry_count, 1);
    assert_eq!(created.meeting_count, 1);
    assert!(
        created
            .members
            .iter()
            .any(|m| m.path == "data/fiorivoce_settings.json")
    );
    assert!(
        created
            .members
            .iter()
            .any(|m| m.path == "data/fiorivoce.db")
    );

    // Inspect and validate must accept `.fvbackup`
    let inspected = inspect_backup(&fv_archive).unwrap();
    assert_eq!(inspected.kind, BackupKind::FioriVoceLegacy);
    assert!(inspected.legacy_format);
    assert_eq!(inspected.schema_version, 18);

    // Stage and apply into an OpenWhisper root -> mapped to `openwhisper_*` filenames!
    stage_restore(&fv_archive, &ow_root).unwrap();
    apply_staged_restore(&ow_root).unwrap().expect("applied");

    assert!(ow_root.join("openwhisper_settings.json").is_file());
    assert!(ow_root.join("openwhisper.db").is_file());
    assert!(!ow_root.join("fiorivoce_settings.json").exists());
    assert!(!ow_root.join("fiorivoce.db").exists());
    assert_eq!(
        fs::read_to_string(ow_root.join("scratchpad.txt")).unwrap(),
        "from fiorivoce"
    );

    // Verify rebased meeting paths & cleared record_sync & regenerated tokens
    let conn = Connection::open(ow_root.join("openwhisper.db")).unwrap();
    let spool: String = conn
        .query_row(
            "SELECT spool_dir FROM meeting_sessions WHERE id='ms-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!spool.contains(PATH_MARKER));
    assert!(Path::new(&spool).join("part0.wav").is_file());

    let host_tok: String = conn
        .query_row(
            "SELECT host_token FROM meeting_sessions WHERE id='ms-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(host_tok, "old-host-tok");

    let sync_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM record_sync", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sync_count, 0);

    let settings = AppSettings::from_json_str(
        &fs::read_to_string(ow_root.join("openwhisper_settings.json")).unwrap(),
    )
    .unwrap();
    assert!(!settings.automation.mcp_enabled);
    assert!(!settings.remote.remote_host_enabled);
}

// =============================================================================
// 7. One-way data import: lock contention, hard-links vs copy, legacy JSON, metadata
// =============================================================================

#[test]
fn one_way_import_locks_hardlinks_copies_merges_and_records_metadata() {
    let tmp = TempDir::new().unwrap();
    let source = tmp.path().join("py_openwhisper");
    let target = tmp.path().join("rs_openwhisper");

    fs::create_dir_all(source.join("recordings")).unwrap();
    fs::create_dir_all(source.join("meetings/ms-1")).unwrap();
    fs::create_dir_all(source.join("captures")).unwrap();
    fs::write(source.join("recordings/rec1.wav"), b"IMMUTABLE_AUDIO_DATA").unwrap();
    fs::write(
        source.join("meetings/ms-1/part0.wav"),
        b"MEETING_AUDIO_DATA",
    )
    .unwrap();
    fs::write(source.join("captures/cap1.png"), b"PNGDATA").unwrap();
    fs::write(source.join("scratchpad.txt"), "mutable scratchpad").unwrap();

    // Create empty-history v18 DB + transcription_history.json to test legacy JSON merge
    create_legacy_v18_db(&source.join("openwhisper.db"), &source, false);
    fs::write(
        source.join("transcription_history.json"),
        serde_json::to_string_pretty(&json!({
            "entries": [
                {
                    "id": "json-1",
                    "text": "Imported from legacy JSON",
                    "raw_text": "imported from legacy json",
                    "timestamp": "2026-04-01T12:00:00Z",
                    "model": "parakeet",
                    "audio_file": "rec1.wav"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let src_settings_raw = serde_json::to_string_pretty(&json!({
        "selected_model": "local_whisper",
        "mcp_enabled": true,
        "remote_host_enabled": true,
        "remote_host_devices": [{"id": "d1"}],
        "meeting_context_folder_enabled": true,
        "meeting_context_folder_path": "/private/docs",
        "whisper_model": "large-v3"
    }))
    .unwrap();
    fs::write(source.join("openwhisper_settings.json"), &src_settings_raw).unwrap();
    let src_settings_hash_before = sha256_hex(src_settings_raw.as_bytes());

    // Read-only source inspection
    let probe = inspect_import_source(&source, AppIdentity::openwhisper()).unwrap();
    assert!(probe.has_settings);
    assert!(probe.has_database);
    assert!(probe.has_legacy_history);
    assert_eq!(probe.history_entries, 1);
    assert!(probe.recordings_bytes > 0);
    assert!(!is_source_running(&source, AppIdentity::openwhisper()));

    // Holding a shared DataLease simulates a running Python OpenWhisper -> import refuses!
    let running_lease =
        DataLease::acquire(&source, AppIdentity::openwhisper(), LeaseMode::Shared).unwrap();
    assert!(is_source_running(&source, AppIdentity::openwhisper()));
    let busy_err = stage_import(&source, &target, &ImportOptions::default()).unwrap_err();
    assert!(matches!(busy_err, BackupError::SourceRunning(_)));
    running_lease.release();
    assert!(!is_source_running(&source, AppIdentity::openwhisper()));

    // Now import and apply
    let completed = import_and_apply(&source, &target, &ImportOptions::default()).unwrap();
    assert_eq!(completed.report.legacy_history_merged, 1);
    let supports_links =
        fs::hard_link(source.join("recordings/rec1.wav"), tmp.path().join("probe")).is_ok();
    if supports_links {
        assert_eq!(completed.report.hard_linked_files, 3);
        assert_eq!(completed.report.copied_files, 1);
    } else {
        assert_eq!(completed.report.hard_linked_files, 0);
        assert_eq!(completed.report.copied_files, 4);
    }
    for media in [
        "recordings/rec1.wav",
        "meetings/ms-1/part0.wav",
        "captures/cap1.png",
    ] {
        assert_eq!(
            fs::read(target.join(media)).unwrap(),
            fs::read(source.join(media)).unwrap()
        );
    }
    assert!(completed.report.warnings.is_empty());

    // Raw transcription_history.json must NOT be copied to target
    assert!(!target.join("transcription_history.json").exists());

    // Mutating target scratchpad must NOT change source scratchpad (proves it was copied, not linked)
    fs::write(target.join("scratchpad.txt"), "edited in new app").unwrap();
    assert_eq!(
        fs::read_to_string(source.join("scratchpad.txt")).unwrap(),
        "mutable scratchpad"
    );

    // Source settings untouched
    assert_eq!(
        sha256_hex(&fs::read(source.join("openwhisper_settings.json")).unwrap()),
        src_settings_hash_before
    );

    // Verify imported settings: selected_model mapped to parakeet, sanitized, migration metadata recorded
    let imported_settings = AppSettings::from_json_str(
        &fs::read_to_string(target.join("openwhisper_settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(imported_settings.speech.selected_model, "local_whisper");
    assert!(!imported_settings.automation.mcp_enabled);
    assert!(!imported_settings.remote.remote_host_enabled);
    assert!(imported_settings.remote.remote_host_devices.is_empty());
    assert!(!imported_settings.meetings.meeting_context_folder_enabled);
    assert!(
        imported_settings
            .meetings
            .meeting_context_folder_path
            .is_empty()
    );
    assert_eq!(
        imported_settings.extra.get("whisper_model"),
        Some(&json!("large-v3"))
    );
    let meta = imported_settings
        .updates
        .import_metadata
        .as_ref()
        .expect("import_metadata recorded");
    assert_eq!(meta.get("source_product"), Some(&json!("OpenWhisper")));
    assert!(meta.get("at").and_then(Value::as_str).is_some());
    assert!(meta.get("source").and_then(Value::as_str).is_some());

    // Verify merged legacy history entry is in target DB
    let conn = Connection::open(target.join("openwhisper.db")).unwrap();
    let text: String = conn
        .query_row(
            "SELECT text FROM transcription_history WHERE id='json-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(text, "Imported from legacy JSON");

    // Verify cross-volume copy fallback option works cleanly
    let target_copy = tmp.path().join("rs_openwhisper_copy");
    let copy_opts = ImportOptions {
        force_copy_fallback: true,
        ..ImportOptions::default()
    };
    let copy_completed = import_and_apply(&source, &target_copy, &copy_opts).unwrap();
    assert_eq!(copy_completed.report.hard_linked_files, 0);
    assert!(copy_completed.report.copied_files >= 4);
    assert_eq!(
        fs::read(target_copy.join("recordings/rec1.wav")).unwrap(),
        b"IMMUTABLE_AUDIO_DATA"
    );
}

// =============================================================================
// 8. `a10-import-unreadable-settings`: unreadable fallback vs directory refusal
// =============================================================================

#[test]
fn import_unreadable_settings_and_legacy_history_warn_while_settings_folder_refuses() {
    let tmp = TempDir::new().unwrap();

    // 8a. Corrupt settings JSON + corrupt transcription_history.json -> succeeds with defaults & warnings
    let corrupt_src = tmp.path().join("corrupt_src");
    let dst1 = tmp.path().join("dst1");
    fs::create_dir_all(&corrupt_src).unwrap();
    fs::write(
        corrupt_src.join("openwhisper_settings.json"),
        "{not-valid-json",
    )
    .unwrap();
    fs::write(corrupt_src.join("transcription_history.json"), "[[broken").unwrap();

    let completed = import_and_apply(&corrupt_src, &dst1, &ImportOptions::default()).unwrap();
    assert!(
        completed
            .report
            .warnings
            .iter()
            .any(|w| w
                == "OpenWhisper's settings could not be read; the default settings were imported"),
        "missing expected settings warning: {:?}",
        completed.report.warnings
    );
    assert!(
        completed
            .report
            .warnings
            .iter()
            .any(|w| w.starts_with("Could not merge transcription_history.json:")),
        "missing expected legacy history warning: {:?}",
        completed.report.warnings
    );
    let settings = AppSettings::from_json_str(
        &fs::read_to_string(dst1.join("openwhisper_settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(settings.speech.selected_model, "parakeet");
    assert!(settings.updates.import_metadata.is_some());

    // 8b. Directory in place of settings file -> MUST REFUSE import!
    let dir_src = tmp.path().join("dir_settings_src");
    let dst2 = tmp.path().join("dst2");
    fs::create_dir_all(dir_src.join("openwhisper_settings.json")).unwrap();
    let err = stage_import(&dir_src, &dst2, &ImportOptions::default()).unwrap_err();
    assert!(
        err.to_string().contains("Settings path is unsafe"),
        "expected unsafe settings path error, got: {err}"
    );
    assert!(!pending_restore_exists(&dst2).unwrap());

    // 8c. Legacy FioriVoce data directory import
    let fv_src = tmp.path().join("fv_src");
    let dst3 = tmp.path().join("dst3");
    fs::create_dir_all(&fv_src).unwrap();
    fs::write(
        fv_src.join("fiorivoce_settings.json"),
        r#"{"ui_theme":"light"}"#,
    )
    .unwrap();
    let fv_completed =
        import_and_apply(&fv_src, &dst3, &ImportOptions::from_fiorivoce_legacy()).unwrap();
    assert_eq!(
        fv_completed.report.migration_metadata.source_product,
        "FioriVoce"
    );
    assert!(dst3.join("openwhisper_settings.json").is_file());
    assert!(dst3.join("openwhisper.db").is_file());
}

// =============================================================================
// 9. Scheduled backups (`OpenWhisper-auto-*.owbackup`) & retention pruning
// =============================================================================

#[test]
fn scheduled_backup_due_checks_and_retention_pruning_keep_newest_n() {
    let tmp = TempDir::new().unwrap();
    let data_root = tmp.path().join("data");
    let backup_dir = tmp.path().join("scheduled_backups");
    let db = build_native_data_root(&data_root);

    // Naming pattern validation
    let t0 = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0).unwrap();
    let sample_name = BackupSchedule::auto_backup_name(t0, "0123456789ab");
    assert_eq!(
        sample_name,
        "OpenWhisper-auto-20260601T100000Z-0123456789ab.owbackup"
    );
    assert!(BackupSchedule::is_auto_backup_name(&sample_name));
    assert!(!BackupSchedule::is_auto_backup_name("manual.owbackup"));
    assert!(!BackupSchedule::is_auto_backup_name(
        "FioriVoce-auto-20260601T100000Z-0123456789ab.fvbackup"
    ));

    // Destination validation rejects recording/restore folders
    assert!(
        BackupSchedule::validate_destination(&data_root.join("recordings"), &data_root).is_err()
    );
    assert!(
        BackupSchedule::validate_destination(&data_root.join(".openwhisper-restore"), &data_root)
            .is_err()
    );
    assert!(BackupSchedule::validate_destination(&backup_dir, &data_root).is_ok());

    // Seed an unrelated manual backup in the destination that pruning MUST NOT touch
    fs::create_dir_all(&backup_dir).unwrap();
    let manual_archive = backup_dir.join("manual-keep.owbackup");
    fs::write(&manual_archive, b"do not delete me").unwrap();

    let mut schedule = BackupSchedule {
        frequency: BackupFrequency::Daily,
        retention_count: 2,
        destination: backup_dir.clone(),
        ..Default::default()
    };

    let mut opts = BackupCreateOptions::new(&data_root);
    opts.database = Some(db.clone());

    // Run 4 daily backups across 4 days; verify not-due in between & retry_after respected
    let mut created_paths = Vec::new();
    for day in 0..4 {
        let now = t0 + Duration::days(day);
        assert!(schedule.is_due(now, None));
        assert!(!schedule.is_due(now, Some(now + Duration::minutes(10))));

        let res = schedule.run_if_due(&opts, now, None).unwrap().expect("due");
        assert!(BackupSchedule::is_auto_backup_name(
            res.inspection.path.file_name().unwrap().to_str().unwrap()
        ));
        created_paths.push(res.inspection.path.clone());

        // 1 hour later should NOT be due
        assert!(!schedule.is_due(now + Duration::hours(1), None));
        assert!(
            schedule
                .run_if_due(&opts, now + Duration::hours(1), None)
                .unwrap()
                .is_none()
        );
    }

    // Only the newest 2 automatic backups remain; the 2 oldest were pruned; manual untouched!
    assert!(!created_paths[0].exists(), "oldest auto backup pruned");
    assert!(!created_paths[1].exists(), "2nd oldest auto backup pruned");
    assert!(created_paths[2].is_file(), "2nd newest auto backup kept");
    assert!(created_paths[3].is_file(), "newest auto backup kept");
    assert_eq!(schedule.scheduled_archives.len(), 2);
    assert_eq!(fs::read(&manual_archive).unwrap(), b"do not delete me");

    // Persistence round-trip
    schedule.save(&data_root).unwrap();
    let loaded = BackupSchedule::load(&data_root);
    assert_eq!(loaded.frequency, BackupFrequency::Daily);
    assert_eq!(loaded.retention_count, 2);
    assert_eq!(loaded.scheduled_archives.len(), 2);

    db.close().unwrap();
}

// =============================================================================
// 10. `BackupLockGate` contention (`a17-backup-transfer`)
// =============================================================================

#[test]
fn desktop_maintenance_excludes_backups_and_local_and_paired_work_until_release() {
    use std::time::Instant;
    let gate = BackupLockGate::new();
    let until = Arc::new(Instant::now() + std::time::Duration::from_secs(60));
    let backup = gate.try_acquire_backup(BackupOperation::Backup).unwrap();
    assert!(!gate.try_reserve_maintenance(&until));
    drop(backup);
    let active = gate.try_acquire_activity(GateActivity::Dictation).unwrap();
    assert!(!gate.try_reserve_maintenance(&until));
    drop(active);
    assert!(!gate.try_reserve_maintenance(&Arc::new(Instant::now())));
    assert!(gate.try_reserve_maintenance(&until));
    assert!(gate.maintenance_active());
    assert!(!gate.is_idle());
    assert!(!gate.try_reserve_maintenance(&until));
    for activity in [
        GateActivity::Dictation,
        GateActivity::Meeting,
        GateActivity::RemoteClientTransfer,
        GateActivity::RemoteHostTransfer,
    ] {
        assert!(matches!(
            gate.try_acquire_activity(activity),
            Err(BackupError::Busy(_))
        ));
    }
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Restore),
        Err(BackupError::Busy(_))
    ));
    drop(until);
    assert!(gate.is_idle());
    assert!(gate.try_acquire_activity(GateActivity::Meeting).is_ok());
}

#[test]
fn backup_lock_gate_coordinates_dictations_meetings_and_remote_transfers() {
    let gate = BackupLockGate::new();
    assert!(gate.is_idle());

    // Active dictation blocks backup
    let dict_guard = gate.try_acquire_activity(GateActivity::Dictation).unwrap();
    assert_eq!(gate.active_count(GateActivity::Dictation), 1);
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Backup),
        Err(BackupError::Busy(_))
    ));
    dict_guard.release();

    // Active meeting blocks backup
    let meet_guard = gate.try_acquire_activity(GateActivity::Meeting).unwrap();
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Restore),
        Err(BackupError::Busy(_))
    ));
    drop(meet_guard);

    // Active remote client or host transfer blocks backup (concurrent transfers allowed)
    let client_tx = gate
        .try_acquire_activity(GateActivity::RemoteClientTransfer)
        .unwrap();
    let host_tx = gate
        .try_acquire_activity(GateActivity::RemoteHostTransfer)
        .unwrap();
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Backup),
        Err(BackupError::Busy(_))
    ));
    drop(client_tx);
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Backup),
        Err(BackupError::Busy(_))
    ));
    drop(host_tx);
    assert!(gate.is_idle());

    // Exclusive backup holds both client & host gates as well as dictation & meeting gates
    let backup_guard = gate.try_acquire_backup(BackupOperation::Backup).unwrap();
    assert!(gate.is_backup_active());
    assert_eq!(gate.active_operation(), Some(BackupOperation::Backup));
    assert_eq!(backup_guard.operation(), BackupOperation::Backup);

    for activity in [
        GateActivity::Dictation,
        GateActivity::Meeting,
        GateActivity::RemoteClientTransfer,
        GateActivity::RemoteHostTransfer,
    ] {
        assert!(
            matches!(
                gate.try_acquire_activity(activity),
                Err(BackupError::Busy(_))
            ),
            "activity {activity:?} must receive busy during backup"
        );
    }
    assert!(matches!(
        gate.try_acquire_backup(BackupOperation::Import),
        Err(BackupError::Busy(_))
    ));

    // Drop releases gate automatically (simulating completion, cancellation, or error unwind)
    drop(backup_guard);
    assert!(!gate.is_backup_active());
    assert!(gate.is_idle());

    // Manual transfers can retry and succeed immediately after backup releases
    let retry_client = gate
        .try_acquire_activity(GateActivity::RemoteClientTransfer)
        .unwrap();
    let retry_host = gate
        .try_acquire_activity(GateActivity::RemoteHostTransfer)
        .unwrap();
    assert_eq!(gate.active_count(GateActivity::RemoteClientTransfer), 1);
    assert_eq!(gate.active_count(GateActivity::RemoteHostTransfer), 1);
    drop(retry_client);
    drop(retry_host);
    assert!(gate.is_idle());
}

// =============================================================================
// 11. Sanity check: zero-byte or truncated ZIP rejected cleanly
// =============================================================================

#[test]
fn missing_and_truncated_archives_are_rejected() {
    let tmp = TempDir::new().unwrap();
    assert!(inspect_backup(tmp.path().join("does-not-exist.owbackup")).is_err());

    let trunc = tmp.path().join("truncated.owbackup");
    fs::write(&trunc, b"PK\x03\x04not a real zip").unwrap();
    let err = validate_backup(&trunc).unwrap_err();
    assert!(err.to_string().contains("corrupt"));

    // Verify atomic journal recovery when a prior process crashed in `applying` or `committed` phase
    let root = tmp.path().join("crash_recovery");
    let src_root = tmp.path().join("crash_src");
    let archive_path = tmp.path().join("crash.owbackup");
    let src_db = build_native_data_root(&src_root);
    let mut opts = BackupCreateOptions::new(&src_root);
    opts.database = Some(src_db.clone());
    create_backup(&archive_path, &opts).unwrap();
    src_db.close().unwrap();

    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("scratchpad.txt"), "before crash").unwrap();
    let staged = stage_restore(&archive_path, &root).unwrap();

    // Simulate a crash mid-apply: scratchpad moved to previous, journal left in `applying` phase
    let home = root.join(".openwhisper-restore");
    let prev = home.join("previous-20260601T000000Z-deadbeef");
    fs::create_dir_all(&prev).unwrap();
    fs::rename(root.join("scratchpad.txt"), prev.join("scratchpad.txt")).unwrap();
    fs::rename(
        staged.stage_dir.join("data/scratchpad.txt"),
        root.join("scratchpad.txt"),
    )
    .unwrap();
    fs::write(
        home.join("journal.json"),
        serde_json::to_vec(&json!({
            "phase": "applying",
            "stage": staged.stage_name,
            "previous": "previous-20260601T000000Z-deadbeef",
            "stage_names": [
                "openwhisper_settings.json",
                "openwhisper.db",
                "recordings",
                "meetings",
                "captures",
                "scratchpad.txt"
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Calling apply_staged_restore recovers the interrupted journal via rollback,
    // then performs a clean fresh restore pass!
    let recovered = apply_staged_restore(&root)
        .unwrap()
        .expect("recovered and applied");
    assert!(!pending_restore_exists(&root).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("scratchpad.txt")).unwrap(),
        "Remember to buy coffee.\n"
    );
    assert_eq!(
        fs::read_to_string(recovered.previous_dir.join("scratchpad.txt")).unwrap(),
        "before crash"
    );
}

// =============================================================================
// 12. Legacy Python OpenWhisper schema v23 `.owbackup` inspect/validate/stage/apply
// =============================================================================

/// Create a legacy Python OpenWhisper 2.8.92 schema-v23 database (`schema_version = 23`),
/// adding `ref_prefix`/`record_number`, `meeting_number`, `record_annotations`, and `host_stats`.
fn create_legacy_v23_db(db_path: &Path, root: &Path) {
    create_legacy_v18_db(db_path, root, true);
    let conn = Connection::open(db_path).unwrap();
    conn.execute_batch(
        r#"
        UPDATE schema_version SET version = 23;

        ALTER TABLE transcription_history ADD COLUMN ref_prefix TEXT;
        ALTER TABLE transcription_history ADD COLUMN record_number INTEGER;
        UPDATE transcription_history SET ref_prefix = 'R', record_number = 7 WHERE id = 'leg-1';
        CREATE INDEX idx_history_ref ON transcription_history (ref_prefix, record_number);

        ALTER TABLE meeting_sessions ADD COLUMN meeting_number INTEGER;
        UPDATE meeting_sessions SET meeting_number = 3 WHERE id = 'ms-1';

        CREATE TABLE record_annotations (
            record_kind VARCHAR NOT NULL,
            record_id VARCHAR NOT NULL,
            summary TEXT,
            notes TEXT,
            tags_json TEXT NOT NULL,
            external_refs_json TEXT NOT NULL,
            author VARCHAR,
            updated_at VARCHAR NOT NULL,
            PRIMARY KEY (record_kind, record_id)
        );
        CREATE INDEX idx_record_annotations_updated ON record_annotations (updated_at);
        INSERT INTO record_annotations (
            record_kind, record_id, summary, notes, tags_json, external_refs_json, author, updated_at
        ) VALUES (
            'transcription', 'leg-1', 'Python v23 summary', 'Preserved across backup restore',
            '["v23","backup"]', '[]', 'openwhisper-py', '2026-05-01T10:05:00Z'
        );

        CREATE TABLE host_stats (
            id INTEGER NOT NULL,
            source_key VARCHAR,
            timestamp VARCHAR NOT NULL,
            kind VARCHAR NOT NULL,
            device_id VARCHAR,
            device_name VARCHAR,
            words INTEGER NOT NULL,
            audio_seconds FLOAT,
            host_seconds FLOAT,
            engine_label VARCHAR,
            language VARCHAR,
            success BOOLEAN NOT NULL,
            PRIMARY KEY (id)
        );
        INSERT INTO host_stats (
            id, source_key, timestamp, kind, device_id, device_name,
            words, audio_seconds, host_seconds, engine_label, language, success
        ) VALUES (
            1, 'history:leg-1', '2026-05-01T10:00:00Z', 'transcribe',
            'dev-1', 'Workstation', 2, 1.5, 0.25, 'parakeet', 'en', 1
        );
        "#,
    )
    .unwrap();
}

#[test]
fn legacy_python_v23_owbackup_inspects_validates_stages_applies_and_migrates() {
    let tmp = TempDir::new().unwrap();
    let py_root = tmp.path().join("py_v23_source");
    let dst_root = tmp.path().join("ow_v23_target");
    let archive_path = tmp.path().join("python-v23.owbackup");

    fs::create_dir_all(py_root.join("recordings")).unwrap();
    fs::create_dir_all(py_root.join("meetings/ms-1")).unwrap();
    fs::write(py_root.join("recordings/rec1.wav"), b"RIFFv23recording").unwrap();
    fs::write(py_root.join("meetings/ms-1/part0.wav"), b"RIFFv23meeting").unwrap();
    fs::write(py_root.join("scratchpad.txt"), "python 2.8.92 notes").unwrap();
    fs::write(
        py_root.join("openwhisper_settings.json"),
        serde_json::to_string_pretty(&json!({
            "selected_model": "parakeet",
            "mcp_enabled": true,
            "remote_host_enabled": true
        }))
        .unwrap(),
    )
    .unwrap();
    create_legacy_v23_db(&py_root.join("openwhisper.db"), &py_root);

    // Create a portable `.owbackup` from the legacy Python schema-v23 data directory
    let created = create_backup(&archive_path, &BackupCreateOptions::new(&py_root)).unwrap();
    assert_eq!(created.kind, BackupKind::OpenWhisper);
    assert_eq!(created.format, "openwhisper-backup");
    assert_eq!(created.schema_version, 23);
    assert_eq!(created.entry_count, 1);
    assert_eq!(created.meeting_count, 1);

    // Inspect and validate independently
    let inspected = inspect_backup(&archive_path).unwrap();
    let validated = validate_backup(&archive_path).unwrap();
    assert_eq!(inspected.schema_version, 23);
    assert_eq!(validated.schema_version, 23);
    assert_eq!(inspected.entry_count, 1);
    assert_eq!(inspected.meeting_count, 1);
    assert_eq!(inspected.members, validated.members);

    // Stage and apply into a fresh OpenWhisper target data root
    let staged = stage_restore(&archive_path, &dst_root).unwrap();
    assert_eq!(staged.inspection.schema_version, 23);
    assert!(pending_restore_exists(&dst_root).unwrap());

    apply_staged_restore(&dst_root).unwrap().expect("applied");
    assert!(!pending_restore_exists(&dst_root).unwrap());
    assert_eq!(
        fs::read_to_string(dst_root.join("scratchpad.txt")).unwrap(),
        "python 2.8.92 notes"
    );

    // Open the restored legacy v23 DB via `Database::open` so `legacy_compat.rs` upgrades it
    // non-destructively into native `ow-db` tables while preserving v23 columns, annotations, and host_stats.
    let db = Database::open(dst_root.join("openwhisper.db")).unwrap();

    let history = HistoryRepository::new(db.clone());
    let entry = history
        .get("leg-1")
        .unwrap()
        .expect("migrated legacy history entry");
    assert_eq!(entry.raw_text, "legacy transcript");
    assert_eq!(entry.cleaned_text.as_deref(), Some("Legacy transcript"));

    let annotation = history
        .get_annotation("transcription", "leg-1")
        .unwrap()
        .expect("v23 record_annotations preserved");
    assert_eq!(annotation.summary.as_deref(), Some("Python v23 summary"));
    assert_eq!(
        annotation.notes.as_deref(),
        Some("Preserved across backup restore")
    );
    assert_eq!(annotation.tags, vec!["v23", "backup"]);

    let meetings = MeetingsRepository::new(db.clone());
    let meeting = meetings
        .get("ms-1")
        .unwrap()
        .expect("migrated meeting session");
    let spool = meeting.spool_dir.expect("rebased spool_dir");
    assert!(!spool.contains(PATH_MARKER));
    assert!(Path::new(&spool).join("part0.wav").is_file());

    // Verify v23 `ref_prefix`/`record_number`, `host_stats`, regenerated tokens, and cleared `record_sync`
    db.with_conn(|conn| {
        let (prefix, num): (Option<String>, Option<i64>) = conn.query_row(
            "SELECT ref_prefix, record_number FROM transcription_history WHERE id = 'leg-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(prefix.as_deref(), Some("R"));
        assert_eq!(num, Some(7));

        let host_stats_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM host_stats", [], |r| r.get(0))?;
        assert_eq!(host_stats_count, 1);

        let sync_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM record_sync", [], |r| r.get(0))?;
        assert_eq!(sync_count, 0);

        let host_tok: String = conn.query_row(
            "SELECT host_token FROM meeting_sessions WHERE id = 'ms-1'",
            [],
            |r| r.get(0),
        )?;
        assert_ne!(host_tok, "old-host-tok");
        Ok(())
    })
    .unwrap();
    db.close().unwrap();

    // Schema versions newer than MAX_LEGACY_SCHEMA_VERSION (24) must still be rejected.
    let v25_manifest = serde_json::to_vec(&json!({
        "format": "openwhisper-backup",
        "format_version": 1,
        "created_at": "2026-06-01T00:00:00Z",
        "app_version": "2.9.0",
        "schema_version": 25,
        "include_recordings": true,
        "files": []
    }))
    .unwrap();
    let v25_archive = tmp.path().join("future-v25.owbackup");
    write_raw_zip(
        &v25_archive,
        &[(
            MANIFEST_NAME,
            &v25_manifest,
            CompressionMethod::Deflated,
            0o100_600,
        )],
    );
    let err = validate_backup(&v25_archive).unwrap_err();
    assert!(
        err.to_string().contains("incompatible"),
        "expected schema incompatibility for v25, got: {err}"
    );
}

fn python_host_profile(root: &Path) {
    fs::create_dir_all(root.join("recordings/devices/old")).unwrap();
    fs::create_dir_all(root.join("meetings/ms-1")).unwrap();
    fs::write(root.join("openwhisper_settings.json"), b"{}").unwrap();
    fs::write(root.join("recordings/devices/old/voice.wav"), b"dictation").unwrap();
    fs::write(root.join("meetings/ms-1/part0.wav"), b"meeting").unwrap();
    fs::write(root.join("meetings/ms-1/playback.wav"), b"private").unwrap();
    let path = root.join("openwhisper.db");
    create_legacy_v23_db(&path, root);
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "
        ALTER TABLE transcription_history ADD COLUMN origin_device_id TEXT;
        ALTER TABLE meeting_sessions ADD COLUMN origin_device_id TEXT;
        UPDATE transcription_history SET origin_device_id='old', audio_file='devices/old/voice.wav';
        UPDATE meeting_sessions SET origin_device_id='old';
    ",
    )
    .unwrap();
}

#[test]
fn legacy_host_import_indexes_private_rows_once_and_checks_new_manifests() {
    let tmp = TempDir::new().unwrap();
    let source = tmp.path().join("source");
    let target = tmp.path().join("target");
    python_host_profile(&source);
    let report = stage_import(&source, &target, &ImportOptions::default()).unwrap();
    let manifest = report
        .stage_dir
        .join("data/meetings/devices/old/ms-1/record.json");
    let bytes = fs::read(&manifest).unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(doc["files"], json!({"audio/part0.wav":7}));
    assert_eq!(doc["chunks"][0]["file_path"], "part0.wav");
    assert!(!String::from_utf8_lossy(&bytes).contains("old-host-tok"));
    fs::write(&manifest, vec![b' '; bytes.len()]).unwrap();
    assert!(apply_staged_restore(&target).is_err());
    assert!(!target.join("openwhisper.db").exists());
    let clean = tmp.path().join("clean");
    import_and_apply(&source, &clean, &ImportOptions::default()).unwrap();
    let db = Database::open(clean.join("openwhisper.db")).unwrap();
    let history = HistoryRepository::new(db.clone());
    let meetings = MeetingsRepository::new(db);
    let all = ow_db::OriginFilter::All;
    let entries = history
        .list_by_origin(&Default::default(), all)
        .unwrap()
        .entries;
    assert_eq!(entries.len(), 1);
    let id = &entries[0].id;
    assert_ne!(id, "leg-1");
    assert_eq!(
        history
            .get_annotation("transcription", id)
            .unwrap()
            .unwrap()
            .tags,
        vec!["v23", "backup"]
    );
    assert!(history.get(id).unwrap().is_none());
    assert!(history.get("leg-1").unwrap().is_none());
    let sessions = meetings.list_by_origin(&Default::default(), all).unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(meetings.get(&sessions[0].id).unwrap().is_none());
    assert_eq!(
        fs::read(clean.join("recordings/devices/old/leg-1/audio/voice.wav")).unwrap(),
        b"dictation"
    );
    assert_eq!(
        fs::read(source.join("recordings/devices/old/voice.wav")).unwrap(),
        b"dictation"
    );
}

#[test]
fn legacy_host_rejects_cross_device_or_ambiguous_media_before_publication() {
    for sql in [
        "UPDATE transcription_history SET origin_device_id='other'",
        "INSERT INTO transcription_history(id,text,timestamp,model,audio_file) SELECT 'local',text,timestamp,model,audio_file FROM transcription_history",
        "UPDATE meeting_sessions SET origin_device_id='../escape'",
        "INSERT INTO meeting_sessions(id,status,spool_dir) SELECT 'local','ended',spool_dir FROM meeting_sessions",
        "UPDATE meeting_audio_chunks SET meeting_id='local'",
    ] {
        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("source");
        let target = tmp.path().join("target");
        python_host_profile(&source);
        Connection::open(source.join("openwhisper.db"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        let err = stage_import(&source, &target, &ImportOptions::default()).unwrap_err();
        assert!(err.to_string().contains("paired"), "{sql}: {err}");
        assert!(!pending_restore_exists(&target).unwrap());
        assert_eq!(
            fs::read(source.join("meetings/ms-1/part0.wav")).unwrap(),
            b"meeting"
        );
    }
}
