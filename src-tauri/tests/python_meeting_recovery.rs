//! End-to-end recovery of a closed Python profile. Uses only temporary
//! directories, an attached SQLite fixture and the scripted speech backend.
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{build_harness, make_test_paths, with_test_profile};
use ow_db::{Database, ImportOptions, apply_staged_restore, stage_import};
use ow_engine::Transcript;
use ow_meeting::capture::{read_wav_pcm16, write_wav_pcm16};
use serde_json::{Value, json};

const ID: &str = "m_abcdef123456";
const FOLDER: &str = "m_abcdef1234";

fn fixture(source: &Path, heartbeat: &str) -> PathBuf {
    fixture_in(source, heartbeat, &make_test_paths(source).meetings_dir)
}

fn fixture_in(source: &Path, heartbeat: &str, meetings: &Path) -> PathBuf {
    let paths = make_test_paths(source);
    let dir = meetings.join(FOLDER);
    fs::create_dir(&dir).unwrap();
    let registered = dir.join("mic_00000.wav");
    write_wav_pcm16(&registered, &vec![0.125; 16000], 16000).unwrap();
    let db = Database::in_memory().unwrap();
    db.with_conn(|conn| {
        conn.execute("ATTACH DATABASE ?1 AS py",[paths.database_file().to_string_lossy().as_ref()])?;
        conn.execute_batch(r#"
            CREATE TABLE py.schema_version(version INTEGER);
            INSERT INTO py.schema_version VALUES(24);
            CREATE TABLE py.transcription_history(
                id TEXT PRIMARY KEY,text TEXT,raw_text TEXT,timestamp TEXT,model TEXT,audio_file TEXT);
            CREATE TABLE py.meeting_sessions(
                id TEXT PRIMARY KEY,title TEXT,status TEXT,started_at TEXT,ended_at TEXT,
                paused_total_s REAL,spool_dir TEXT,app_pid INTEGER,app_heartbeat_at TEXT,
                state_json TEXT,asr_remote_json TEXT);
            CREATE TABLE py.meeting_audio_chunks(
                id INTEGER PRIMARY KEY,meeting_id TEXT,channel TEXT,seq INTEGER,file_path TEXT,
                start_s REAL,duration_s REAL,sample_rate INTEGER,asr_status TEXT);
            CREATE TABLE py.meeting_segments(
                id TEXT PRIMARY KEY,meeting_id TEXT,channel TEXT,start_s REAL,end_s REAL,text TEXT);
            "#)?;
        conn.execute(r#"INSERT INTO py.meeting_sessions VALUES(
            ?1,'Sprint review','paused','2025-10-01T12:00:00Z',NULL,13.5,?2,4242,?3,
            '{"capture":{"device":"mic"},"user_notes":["keep this"]}','{"host":"private"}')"#,
            [ID,dir.to_string_lossy().as_ref(),heartbeat])?;
        conn.execute("INSERT INTO py.meeting_audio_chunks VALUES(1,?1,'mic',0,?2,0.25,1.0,16000,'done')",
            [ID,registered.to_string_lossy().as_ref()])?;
        conn.execute("INSERT INTO py.meeting_segments VALUES('sg_original',?1,'mic',0.25,1.25,'A corrected turn')",[ID])?;
        conn.execute_batch("DETACH DATABASE py")?;
        Ok(())
    }).unwrap();
    // One second covered by the committed chunk, one second converted
    // but not yet registered, and one second at the new native rate.
    fs::write(
        dir.join("mic_session.16k.pcm"),
        8192i16.to_le_bytes().repeat(32000),
    )
    .unwrap();
    let mut pcm = 16384i16.to_le_bytes().repeat(48000);
    pcm.push(42);
    fs::write(dir.join("mic_session.pcm"), pcm).unwrap();
    fs::write(
        dir.join("mic_session.json"),
        json!({
            "sample_rate":48000,"origin_s":0.25,"pcm_origin_s":2.25,
            "prefix_16k_samples":32000,"sample_count":47000,"pcm_active":true
        })
        .to_string(),
    )
    .unwrap();
    for (channel, start) in [("mic", 0.25), ("loopback", 4.0)] {
        fs::write(
            dir.join(format!("{channel}_00000.wav.recovery.json")),
            json!({
                "version":1,"meeting_id":ID,"channel":channel,"seq":0,
                "start_s":start,"duration_s":999,"sample_rate":16000
            })
            .to_string(),
        )
        .unwrap();
    }
    write_wav_pcm16(
        &dir.join("loopback_00000.wav.orphan"),
        &vec![0.75; 8000],
        16000,
    )
    .unwrap();
    dir
}

#[test]
fn python_meeting_recovery_refuses_live_or_uncertain_owners_before_staging() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let dir = fixture(old.path(), "2099-01-01T00:00:00Z");
    let before = fs::read(old.path().join("openwhisper.db")).unwrap();
    for alive in [Some(true), None, Some(false)] {
        let opts = ImportOptions {
            pid_is_alive: match alive {
                Some(true) => |pid| {
                    assert_eq!(pid, 4242);
                    Some(true)
                },
                None => |_| None,
                Some(false) => |_| Some(false),
            },
            ..Default::default()
        };
        let result = stage_import(old.path(), target.path(), &opts);
        if alive == Some(false) {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(ow_db::BackupError::SourceRunning(_))));
            assert!(!ow_db::pending_restore_exists(target.path()).unwrap());
        }
        assert_eq!(fs::read(old.path().join("openwhisper.db")).unwrap(), before);
        assert!(!dir.join("manifest.json").exists());
    }
}

#[test]
fn python_meeting_recovery_skips_redundant_audio_and_discards_only_the_import() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let source = fixture(old.path(), "2024-01-01T00:00:00Z");
    let paths = make_test_paths(target.path());
    let fake = build_harness(vec![]);
    ow_db::import_and_apply(old.path(), &paths.data_dir, &ImportOptions::default()).unwrap();
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    let dir = paths.meetings_dir.join(FOLDER);
    c.database()
        .with_conn(|conn| {
            conn.execute("UPDATE meetings SET status='ended' WHERE id=?1", [ID])?;
            Ok(())
        })
        .unwrap();
    // The old conversion completed. Its prefix is covered by the sole
    // registered chunk and unlink of the old raw window failed.
    fs::write(dir.join("mic_session.16k.pcm"), [0; 32000]).unwrap();
    fs::write(
        dir.join("mic_session.json"),
        json!({
            "sample_rate":16000,"origin_s":0.25,"pcm_active":false
        })
        .to_string(),
    )
    .unwrap();
    let sidecar = dir.join("loopback_00000.wav.recovery.json");
    let original = fs::read(&sidecar).unwrap();
    fs::write(
        &sidecar,
        json!({
            "meeting_id":"other_meeting","channel":"loopback","seq":0,"start_s":4.0
        })
        .to_string(),
    )
    .unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());

    // Older metadata cannot distinguish a converted source from a new
    // suffix. Do not append the raw file a second time or delete it.
    let raw = dir.join("mic_session.pcm");
    let before = fs::read(&raw).unwrap();
    fs::write(
        dir.join("mic_session.json"),
        json!({"sample_rate": 16000, "origin_s": 0.25}).to_string(),
    )
    .unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    assert_eq!(fs::read(&raw).unwrap(), before);
    fs::write(&sidecar, original).unwrap();
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);
    c.database().with_conn(|conn|{
        conn.execute("UPDATE meetings SET state_json='{\"finalization\":{\"card_deferred\":true}}' WHERE id=?1",[ID])?;
        Ok(())
    }).unwrap();
    assert!(!c.resolve_recoverable_meeting(ID, "discard").unwrap().ok);
    c.database()
        .with_conn(|conn| {
            conn.execute("UPDATE meetings SET state_json=NULL WHERE id=?1", [ID])?;
            Ok(())
        })
        .unwrap();
    assert!(c.resolve_recoverable_meeting(ID, "discard").unwrap().ok);
    assert!(!dir.exists());
    assert!(c.meetings_repo().python_chunks(ID).unwrap().is_empty());
    assert!(source.join("loopback_00000.wav.orphan").is_file());
    assert!(source.join("mic_00000.wav").is_file());
}

#[test]
fn python_meeting_recovery_rejects_an_unrelated_profile_with_the_same_id() {
    let old = tempfile::tempdir().unwrap();
    let unrelated = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    fixture(old.path(), "2024-01-01T00:00:00Z");
    let other = fixture(unrelated.path(), "2024-01-01T00:00:00Z");
    let before = fs::read(other.join("mic_session.pcm")).unwrap();
    Database::in_memory()
        .unwrap()
        .with_conn(|conn| {
            let db = old.path().join("openwhisper.db");
            conn.execute("ATTACH DATABASE ?1 AS py", [db.to_str().unwrap()])?;
            conn.execute(
                "UPDATE py.meeting_sessions SET spool_dir=?1",
                [other.to_str().unwrap()],
            )?;
            conn.execute_batch("DETACH DATABASE py")?;
            Ok(())
        })
        .unwrap();
    let err = stage_import(old.path(), target.path(), &ImportOptions::default()).unwrap_err();
    assert!(
        err.to_string()
            .contains("outside its local recording folder")
    );
    assert!(!ow_db::pending_restore_exists(target.path()).unwrap());
    assert_eq!(fs::read(other.join("mic_session.pcm")).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn python_meeting_recovery_accepts_a_profile_under_an_aliased_parent() {
    // Reproduce macOS /var -> /private/var even on a Linux test machine.
    let base = tempfile::tempdir().unwrap();
    let real = base.path().join("real");
    let alias = base.path().join("alias");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let old = tempfile::tempdir_in(&alias).unwrap();
    let target = tempfile::tempdir_in(&alias).unwrap();
    let source = fixture(old.path(), "2024-01-01T00:00:00Z");
    let paths = make_test_paths(target.path());
    ow_db::import_and_apply(old.path(), &paths.data_dir, &ImportOptions::default()).unwrap();
    let fake = build_harness(vec![]);
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);

    // A second row can refer to the same directory by its other spelling.
    // Neither meeting may discard a shared folder.
    const SECOND: &str = "m_abcdef123499";
    let other = paths.meetings_dir.join(FOLDER);
    c.database()
        .with_conn(|conn| {
            let row = [SECOND, other.to_str().unwrap()];
            conn.execute(
                "INSERT INTO meeting_sessions(id, spool_dir) VALUES(?1, ?2)",
                row,
            )?;
            conn.execute(
                "INSERT INTO meetings(id,title,status,started_at,created_at,updated_at,spool_dir)
            SELECT ?1,title,status,started_at,created_at,updated_at,?2 FROM meetings LIMIT 1",
                row,
            )?;
            Ok(())
        })
        .unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    assert!(!c.resolve_recoverable_meeting(ID, "discard").unwrap().ok);
    assert!(other.is_dir());
    c.database()
        .with_conn(|conn| {
            conn.execute("DELETE FROM meeting_sessions WHERE id=?1", [SECOND])?;
            conn.execute("DELETE FROM meetings WHERE id=?1", [SECOND])?;
            Ok(())
        })
        .unwrap();
    assert!(c.resolve_recoverable_meeting(ID, "discard").unwrap().ok);
    assert!(!paths.meetings_dir.join(FOLDER).exists());
    assert!(source.join("mic_session.pcm").is_file());
}

#[cfg(unix)]
#[test]
fn python_meeting_recovery_refuses_a_linked_spool_file() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let dir = fixture(old.path(), "2024-01-01T00:00:00Z");
    let unrelated = target.path().join("unrelated");
    fs::write(&unrelated, b"private").unwrap();
    fs::remove_file(dir.join("mic_session.pcm")).unwrap();
    std::os::unix::fs::symlink(&unrelated, dir.join("mic_session.pcm")).unwrap();
    assert!(stage_import(old.path(), target.path(), &ImportOptions::default()).is_err());
    assert_eq!(fs::read(&unrelated).unwrap(), b"private");
    assert!(!ow_db::pending_restore_exists(target.path()).unwrap());
}

#[test]
fn disconnected_recording_drive_preserves_the_import_and_retries_after_restart() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let source = fixture(old.path(), "2024-01-01T00:00:00Z");
    let paths = make_test_paths(target.path());
    ow_db::import_and_apply(old.path(), &paths.data_dir, &ImportOptions::default()).unwrap();
    let fake = build_harness(vec![]);
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    let media = tempfile::tempdir().unwrap();
    let online = media.path().join("volume");
    let offline = media.path().join("detached");
    let selected = online.join("Meetings");
    c.set_save_folder("meetings", selected.to_str().unwrap(), true)
        .unwrap();
    let assigned = selected.join(FOLDER);
    let before = fs::read(assigned.join("mic_session.pcm")).unwrap();
    let original = c.meetings_repo().get(ID).unwrap().unwrap();
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);
    fs::rename(&online, &offline).unwrap();
    let check_offline = |c: &openwhisper_app_lib::controller::AppController| {
        let found = c.list_recoverable_meetings().unwrap();
        assert_eq!(
            found.len(),
            1,
            "an offline drive must not hide an interrupted meeting"
        );
        assert_eq!(found[0].id, ID);
        assert_eq!(json!(found[0])["unavailable"], true);
        for action in ["recover", "discard"] {
            let result = c.resolve_recoverable_meeting(ID, action).unwrap();
            assert!(!result.ok && result.message.contains("Reconnect"));
        }
        let row = c.meetings_repo().get(ID).unwrap().unwrap();
        assert_eq!(row.status, original.status);
        assert_eq!(row.state_json, original.state_json);
        assert_eq!(row.spool_dir, original.spool_dir);
        assert_eq!(c.meetings_repo().list_segments(ID).unwrap().len(), 1);
        assert!(!online.exists());
    };
    check_offline(c);
    // A request to move inaccessible files must not silently succeed.
    assert!(c.set_save_folder("meetings", "", true).is_err());
    assert_eq!(c.save_folders().meetings, selected);
    // Choosing to leave files in place can still switch future recordings
    // to an accessible drive, with access retained only to this assignment.
    c.set_save_folder("meetings", "", false).unwrap();
    check_offline(c);
    c.database().close().unwrap();
    drop(h.controller);
    let h = with_test_profile(h._temp, vec![], false, h.audio, None);
    let c = &h.controller;
    check_offline(c);
    fs::rename(&offline, &online).unwrap();
    let found = c.list_recoverable_meetings().unwrap();
    assert_eq!(found.len(), 1);
    assert_ne!(json!(found[0])["unavailable"], true);
    assert!(found[0].audio_bytes > 0);
    h.speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "Restored audio".into(),
            ..Default::default()
        })
    });
    assert!(c.resolve_recoverable_meeting(ID, "recover").unwrap().ok);
    assert!(!c.resolve_recoverable_meeting(ID, "recover").unwrap().ok);
    assert_eq!(c.meetings_repo().get(ID).unwrap().unwrap().status, "ended");
    let transcript = c.meetings_repo().list_segments(ID).unwrap();
    assert_eq!(transcript.len(), 4);
    assert_eq!(transcript[0].text, "A corrected turn");
    assert_eq!(fs::read(assigned.join("mic_session.pcm")).unwrap(), before);
    assert_eq!(fs::read(source.join("mic_session.pcm")).unwrap(), before);
    assert!(assigned.join("session_mic.wav").is_file());
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    fs::rename(&online, &offline).unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
}

#[test]
fn disconnected_recording_drive_does_not_reoffer_a_deliberately_removed_folder() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let media = tempfile::tempdir().unwrap();
    let selected = media.path().join("Meetings");
    c.set_save_folder("meetings", selected.to_str().unwrap(), false)
        .unwrap();
    let id = "native";
    let assigned = selected.join(id);
    drop(ow_meeting::capture::MeetingSpool::open(&selected, id, "Draft", false).unwrap());
    c.meetings_repo()
        .create(ow_db::NewMeeting {
            id: Some(id.into()),
            title: "Draft".into(),
            spool_dir: Some(assigned.display().to_string()),
            status: Some("needs_recovery".into()),
            ..Default::default()
        })
        .unwrap();
    let detached = media.path().join("detached");
    fs::rename(&selected, &detached).unwrap();
    assert_eq!(c.list_recoverable_meetings().unwrap().len(), 1);
    fs::rename(&detached, &selected).unwrap();
    assert!(c.resolve_recoverable_meeting(id, "discard").unwrap().ok);
    assert!(!assigned.exists());
    fs::rename(&selected, &detached).unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    fs::rename(&detached, &selected).unwrap();
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
}

#[test]
fn meeting_storage_move_and_leave_in_place_survive_restart_and_discard_failure() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let source = fixture(old.path(), "2024-01-01T00:00:00Z");
    let paths = make_test_paths(target.path());
    let fake = build_harness(vec![]);
    ow_db::import_and_apply(old.path(), &paths.data_dir, &ImportOptions::default()).unwrap();
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    let other = tempfile::tempdir().unwrap();
    let reserved = other.path().join(FOLDER);
    fs::create_dir(&reserved).unwrap();
    fs::write(reserved.join("notes"), b"private").unwrap();
    let report = c
        .set_save_folder("meetings", other.path().to_str().unwrap(), true)
        .unwrap();
    assert_eq!(report.moved.meetings, 1);
    assert_eq!(
        report
            .folders
            .iter()
            .find(|item| item.kind == "meetings")
            .unwrap()
            .items,
        1
    );
    let moved = other.path().join(format!("{FOLDER}-2"));
    assert_eq!(c.meeting_audio_folder(ID).unwrap(), moved);
    assert_eq!(
        c.meetings_repo().python_chunks(ID).unwrap()[0].file_path,
        moved.join("mic_00000.wav")
    );
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);

    // Change back to default and restart. Retain only this meeting, never
    // granting a future database permission to scan the old custom root.
    c.set_save_folder("meetings", "", false).unwrap();
    c.database().close().unwrap();
    drop(h.controller);
    let h = with_test_profile(h._temp, vec![], false, h.audio, None);
    let c = &h.controller;
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);

    // A portable backup copies the recording, without the old disk's other
    // folders or the local permission to keep reading from that disk.
    let archive_dir = tempfile::tempdir().unwrap();
    let archive = archive_dir.path().join("recovery.owbackup");
    c.create_backup(Some(archive.clone()), true).unwrap();
    let restored = tempfile::tempdir().unwrap();
    let root = restored.path();
    ow_db::stage_restore(&archive, root).unwrap();
    apply_staged_restore(root).unwrap().unwrap();
    let spool = root.join("meetings").join(format!("{FOLDER}-2"));
    assert_eq!(
        fs::read(spool.join("mic_session.pcm")).unwrap(),
        fs::read(moved.join("mic_session.pcm")).unwrap()
    );
    assert!(spool.join("mic_00000.wav").is_file());
    assert!(!root.join(".ow-retained-meetings.json").exists());
    assert!(!root.join("meetings").join(FOLDER).exists());
    let copy = with_test_profile(restored, vec![], false, build_harness(vec![]).audio, None);
    // On macOS, the restored database records /private/var for /var.
    let spool = spool.canonicalize().unwrap();
    assert_eq!(
        copy.controller
            .meeting_audio_folder(ID)
            .unwrap()
            .canonicalize()
            .unwrap(),
        spool
    );
    assert_eq!(
        copy.controller.meetings_repo().python_chunks(ID).unwrap()[0]
            .file_path
            .canonicalize()
            .unwrap(),
        spool.join("mic_00000.wav")
    );

    c.database()
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE TEMP TRIGGER failed_delete BEFORE DELETE ON meetings
            BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(c.resolve_recoverable_meeting(ID, "discard").is_err());
    assert!(moved.join("mic_session.pcm").is_file());
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, ID);
    c.database()
        .with_conn(|conn| {
            conn.execute_batch("DROP TRIGGER failed_delete")?;
            Ok(())
        })
        .unwrap();
    h.speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "recovered".into(),
            ..Default::default()
        })
    });
    assert!(c.resolve_recoverable_meeting(ID, "recover").unwrap().ok);
    let row = c.meetings_repo().get(ID).unwrap().unwrap();
    let audio = ow_meeting::playback::local_audio(c.meetings_repo(), &row).unwrap();
    assert_eq!(audio.folder(), Some(moved.as_path()));
    assert!(c.delete_meeting(ID).unwrap());
    assert!(!moved.exists());
    assert_eq!(fs::read(reserved.join("notes")).unwrap(), b"private");
    assert!(source.join("mic_session.pcm").is_file());
}

#[test]
fn clearing_meetings_preserves_recordings_and_skips_other_computers_and_busy_rows() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let root = c.save_folders().meetings;
    for (id, status) in [
        ("keep", "ended"),
        ("remove", "ended"),
        ("client", "completed"),
        ("processing", "completed"),
        ("live", "active"),
        ("recover", "needs_recovery"),
    ] {
        let folder = root.join(id);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("session_mic.wav"), b"test recording").unwrap();
        c.meetings_repo()
            .create(ow_db::meetings::NewMeeting {
                id: Some(id.into()),
                title: id.into(),
                status: Some(status.into()),
                metadata_json: (id == "client")
                    .then(|| json!({"origin_device_id":"paired"}).to_string()),
                spool_dir: Some(folder.display().to_string()),
                ..Default::default()
            })
            .unwrap();
    }
    let job = c.refinalize_coordinator().claim("processing").unwrap();
    assert!(c.delete_meeting_with_recordings("keep", false).unwrap());
    assert!(root.join("keep/session_mic.wav").is_file());
    let result = c.clear_past_meetings(true).unwrap();
    assert_eq!(result.deleted, ["remove"]);
    assert_eq!(result.skipped, 1);
    assert!(!root.join("remove").exists());
    assert!(!root.join("keep").exists());
    drop(job);
    assert_eq!(
        c.clear_past_meetings(false).unwrap().deleted,
        ["processing"]
    );
    assert!(root.join("processing/session_mic.wav").is_file());
    assert!(c.clear_past_meetings(true).unwrap().deleted.is_empty());
    assert!(!root.join("processing").exists());
    for id in ["client", "live", "recover"] {
        assert!(
            c.meetings_repo()
                .get_by_origin(id, ow_db::OriginFilter::All)
                .unwrap()
                .is_some()
        );
        assert!(root.join(id).is_dir());
    }
}

#[test]
fn meeting_storage_resolves_native_collisions_and_refuses_untrusted_database_paths() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let root = c.save_folders().meetings;
    let other = tempfile::tempdir().unwrap();
    let destination = other.path().to_str().unwrap();
    let reserved = other.path().join("native");
    fs::create_dir(&reserved).unwrap();
    let id = "native";
    drop(ow_meeting::capture::MeetingSpool::open(&root, id, "Native", false).unwrap());
    c.meetings_repo()
        .create(ow_db::meetings::NewMeeting {
            id: Some(id.into()),
            title: "Native".into(),
            spool_dir: Some(root.join(id).display().to_string()),
            ..Default::default()
        })
        .unwrap();
    c.set_save_folder("meetings", destination, false).unwrap();
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, id);
    c.set_save_folder("meetings", "", false).unwrap();
    c.set_save_folder("meetings", destination, true).unwrap();
    let moved = other.path().join("native-2");
    assert_eq!(c.meeting_audio_folder(id).unwrap(), moved);
    assert_eq!(c.list_recoverable_meetings().unwrap()[0].id, id);
    c.set_save_folder("meetings", "", false).unwrap();
    // A row claiming an unrelated file in that same old root is insufficient.
    let unrelated = other.path().join("untrusted");
    drop(
        ow_meeting::capture::MeetingSpool::open(other.path(), "untrusted", "Untrusted", false)
            .unwrap(),
    );
    c.meetings_repo()
        .create(ow_db::meetings::NewMeeting {
            id: Some("untrusted".into()),
            title: "Untrusted".into(),
            metadata_json: Some(json!({"retained_recording":true}).to_string()),
            spool_dir: Some(unrelated.display().to_string()),
            ..Default::default()
        })
        .unwrap();
    assert!(c.delete_meeting("untrusted").is_err());
    assert!(
        !c.resolve_recoverable_meeting("untrusted", "discard")
            .unwrap()
            .ok
    );
    assert!(c.resolve_recoverable_meeting(id, "discard").unwrap().ok);
    assert!(!moved.exists());
    assert!(reserved.is_dir() && unrelated.is_dir());
}

#[test]
fn python_meeting_recovery_migrates_paused_split_pcm_and_orphans_once() {
    let old = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let source = fixture(old.path(), "2025-10-01T12:00:05+00:00");
    let before = fs::read(old.path().join("openwhisper.db")).unwrap();
    let paths = make_test_paths(target.path());
    let fake = build_harness(vec![]);
    let opts = ImportOptions {
        pid_is_alive: |_| panic!("old heartbeat, possible PID reuse"),
        ..Default::default()
    };
    stage_import(old.path(), &paths.data_dir, &opts).unwrap();
    apply_staged_restore(&paths.data_dir).unwrap().unwrap();
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    let dir = paths.meetings_dir.join(FOLDER);
    let pending = c.list_recoverable_meetings().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, ID);
    assert_eq!(pending[0].title, "Sprint review");
    assert!(!dir.join("session_mic.wav").exists());
    assert!(!c.resolve_recoverable_meeting(FOLDER, "discard").unwrap().ok);
    h.speech.set_responder(|samples, _| {
        Ok(Transcript {
            text: format!("Audio at level {}", (samples[0] * 100.).round()),
            ..Default::default()
        })
    });
    c.database()
        .with_conn(|conn| {
            conn.execute_batch(
                "CREATE TEMP TRIGGER failed_commit BEFORE UPDATE ON meetings
            WHEN new.status='ended' BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(c.resolve_recoverable_meeting(ID, "recover").is_err());
    assert_eq!(c.meetings_repo().list_segments(ID).unwrap().len(), 1);
    assert_eq!(c.list_recoverable_meetings().unwrap().len(), 1);
    assert!(!dir.join("manifest.json").exists());
    c.database()
        .with_conn(|conn| {
            conn.execute_batch("DROP TRIGGER failed_commit")?;
            Ok(())
        })
        .unwrap();
    let recovered = c.resolve_recoverable_meeting(ID, "recover").unwrap();
    assert!(recovered.ok);
    assert_eq!(recovered.detail.unwrap().status, "completed");
    assert!(c.list_recoverable_meetings().unwrap().is_empty());
    let lines = c.meetings_repo().list_segments(ID).unwrap();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0].text, "A corrected turn");
    assert_eq!(
        lines.iter().map(|l| l.start_ms).collect::<Vec<_>>(),
        [250, 1250, 2250, 4000]
    );
    assert_eq!(lines[3].end_ms, 4500);
    assert_eq!(lines[3].channel, "loopback");
    let row = c.meetings_repo().get(ID).unwrap().unwrap();
    assert_eq!(row.paused_total_ms, 13500);
    let doc: Value = serde_json::from_str(row.state_json.as_deref().unwrap()).unwrap();
    assert_eq!(doc["user_notes"][0], "keep this");
    let (samples, rate) = read_wav_pcm16(&dir.join("session_mic.wav")).unwrap();
    assert_eq!((samples.len(), rate), (48000, 16000));
    for (i, level) in [(0, 0.125), (16000, 0.25), (32000, 0.5)] {
        assert!((samples[i] - level).abs() < 0.001);
    }
    let (mix, _) = read_wav_pcm16(&dir.join("meeting-mix.wav")).unwrap();
    assert_eq!(mix.len(), 72000);
    assert_eq!(mix[62000], 0.);
    assert!(mix[65000] > 0.7);
    // Even an in-place change to the import cannot modify a Python capture.
    fs::write(dir.join("mic_session.pcm"), [0u8; 2]).unwrap();
    assert_eq!(
        fs::metadata(source.join("mic_session.pcm")).unwrap().len(),
        96001
    );
    assert!(!source.join("session_mic.wav").exists());
    assert!(source.join("loopback_00000.wav.orphan").is_file());
    assert_eq!(fs::read(old.path().join("openwhisper.db")).unwrap(), before);
}

#[test]
fn custom_python_folders_need_approval_and_restore_only_the_selected_media() {
    use ow_core::AppIdentity;
    let python = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let folders = tempfile::tempdir().unwrap();
    let recordings = folders.path().join("recordings");
    let meetings = folders.path().join("team calls");
    let captures = folders.path().join("captures");
    for dir in [&recordings, &meetings, &captures] {
        fs::create_dir(dir).unwrap();
    }
    let original = fixture_in(python.path(), "2024-01-01T00:00:00Z", &meetings);
    let dictation = recordings.join("note.wav");
    fs::write(&dictation, b"original dictation").unwrap();
    fs::write(recordings.join("unrelated.wav"), b"music").unwrap();
    fs::create_dir(meetings.join("other project")).unwrap();
    fs::write(meetings.join("other project/private"), b"private").unwrap();
    fs::create_dir(captures.join("guide")).unwrap();
    fs::write(captures.join("guide/walkthrough.json"), b"{}").unwrap();
    fs::create_dir(captures.join("screenshots")).unwrap();
    fs::write(captures.join("screenshots/one.png"), b"image").unwrap();
    fs::write(captures.join("screenshots/private.txt"), b"private").unwrap();
    fs::write(captures.join("other.zip"), b"unrelated").unwrap();

    let paths = make_test_paths(python.path());
    fs::write(
        python.path().join("openwhisper_settings.json"),
        json!({
            "save_directory": folders.path(), "meetings_directory": meetings,
            "dictation_dictionary": ["OpenWhisper","Ada"]
        })
        .to_string(),
    )
    .unwrap();
    Database::in_memory()
        .unwrap()
        .with_conn(|conn| {
            conn.execute(
                "ATTACH DATABASE ?1 AS py",
                [paths.database_file().to_str().unwrap()],
            )?;
            conn.execute(
                "INSERT INTO py.transcription_history(id,text,audio_file) VALUES('h1','Words',?1)",
                [dictation.to_str().unwrap()],
            )?;
            conn.execute_batch("DETACH DATABASE py")?;
            Ok(())
        })
        .unwrap();
    let preview = ow_db::inspect_import_source(python.path(), AppIdentity::openwhisper()).unwrap();
    assert_eq!(preview.history_entries, 1);
    assert_eq!(preview.suggested_folders.meetings.as_ref(), Some(&meetings));
    assert_eq!(
        preview.suggested_folders.recordings.as_ref(),
        Some(&recordings)
    );
    assert_eq!(preview.suggested_folders.captures.as_ref(), Some(&captures));
    assert!(stage_import(python.path(), target.path(), &ImportOptions::default()).is_err());
    assert!(!ow_db::pending_restore_exists(target.path()).unwrap());

    let options = ImportOptions {
        folders: preview.suggested_folders,
        ..Default::default()
    };
    let report = stage_import(python.path(), target.path(), &options).unwrap();
    assert_eq!(
        (
            report.history_entries,
            report.meetings,
            report.dictionary_terms
        ),
        (1, 1, 2)
    );
    assert!(!target.path().join("recordings/note.wav").exists());
    apply_staged_restore(target.path()).unwrap().unwrap();
    let root = target.path();
    let copy = root.join("recordings/note.wav");
    assert_eq!(fs::read(&copy).unwrap(), b"original dictation");
    fs::write(copy, b"edited in Rust").unwrap();
    assert_eq!(fs::read(dictation).unwrap(), b"original dictation");
    assert!(root.join("captures/guide/walkthrough.json").is_file());
    assert!(root.join("captures/screenshots/one.png").is_file());
    for unrelated in [
        "recordings/unrelated.wav",
        "meetings/other project",
        "captures/other.zip",
        "captures/screenshots/private.txt",
    ] {
        assert!(!root.join(unrelated).exists());
    }

    let fake = build_harness(vec![]);
    let h = with_test_profile(target, vec![], false, fake.audio, None);
    let c = &h.controller;
    let list = c.list_recoverable_meetings().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, ID);
    assert!(c.resolve_recoverable_meeting(ID, "discard").unwrap().ok);
    assert!(original.join("mic_session.pcm").is_file());
}

#[test]
fn custom_import_does_not_merge_two_meetings_or_read_the_target() {
    let source = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    fixture_in(source.path(), "2024-01-01T00:00:00Z", external.path());
    let stale = source.path().join("meetings").join(FOLDER);
    fs::create_dir(&stale).unwrap();
    fs::write(stale.join("other.wav"), b"different meeting").unwrap();
    for folder in [
        external.path(),
        target.path(),
        source.path().parent().unwrap(),
    ] {
        let mut options = ImportOptions::default();
        options.folders.meetings = Some(folder.to_owned());
        assert!(stage_import(source.path(), target.path(), &options).is_err());
        assert!(!ow_db::pending_restore_exists(target.path()).unwrap());
    }
    assert!(stale.join("other.wav").is_file());
}

#[test]
fn closed_meeting_does_not_authorize_an_unrelated_folder_in_shared_storage() {
    let source = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let spool = fixture_in(source.path(), "2024-01-01T00:00:00Z", external.path());
    let other = external.path().join("unrelated");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("private.txt"), "personal").unwrap();
    let db = make_test_paths(source.path()).database_file();
    Database::in_memory()
        .unwrap()
        .with_conn(|conn| {
            conn.execute("ATTACH DATABASE ?1 AS py", [db.to_str().unwrap()])?;
            conn.execute(
                "UPDATE py.meeting_sessions SET status='completed', spool_dir=?1",
                [other.to_str().unwrap()],
            )?;
            conn.execute_batch("DELETE FROM py.meeting_audio_chunks; DETACH DATABASE py")?;
            Ok(())
        })
        .unwrap();
    let mut options = ImportOptions::default();
    options.folders.meetings = Some(external.path().to_owned());
    let err = stage_import(source.path(), target.path(), &options).unwrap_err();
    assert!(err.to_string().contains("does not belong"), "{err}");
    assert!(!ow_db::pending_restore_exists(target.path()).unwrap());
    assert!(spool.join("mic_session.pcm").is_file());
}
