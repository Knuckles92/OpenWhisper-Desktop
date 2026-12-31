//! Real Python OpenWhisper record adapters on loopback with disposable databases.
#[allow(dead_code)]
mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use openwhisper_app_lib::servers::ServerPortOverrides;
use ow_engine::Transcript;
use ow_meeting::capture::{AudioChannel, AudioFrame};
use ow_platform::capture::FakeScreenCapture;
use serde_json::{Value, json};

fn python(root: &Path, mode: &str) -> Command {
    let mut cmd = Command::new(std::env::var_os("OW_QT_PYTHON").expect("set OW_QT_PYTHON"));
    cmd.current_dir(root)
        .env("OPENWHISPER_DATA_DIR", root)
        .env("HOME", root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env(
            "PYTHONPATH",
            std::env::var_os("OW_QT_SOURCE").expect("set OW_QT_SOURCE"),
        )
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/parity/remote_records_peer.py"))
        .arg(mode);
    cmd
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires local Python OpenWhisper, temporary loopback databases only"]
async fn python_receives_desktop_records_and_returns_a_dictation() {
    let tmp = tempfile::tempdir().unwrap();
    let h = common::make_harness(vec![], true);
    // Persist pairing settings, but never transfer a screenshot of the test machine.
    let c = &h
        .controller
        .with_screen_capture(Arc::new(FakeScreenCapture::dual_monitor_default()));
    let mut peer = python(tmp.path(), "serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut output = BufReader::new(peer.stdout.take().unwrap());
    output.read_line(&mut line).unwrap();
    let ready: Value = serde_json::from_str(&line).expect("Python host ready");
    c.request_remote_pair(
        format!("127.0.0.1:{}", ready["port"]),
        None,
        Some(ready["code"].as_str().unwrap().into()),
        None,
    )
    .await
    .unwrap();
    let (pairing, _) = openwhisper_app_lib::remote_ai::pairing_of(c)().unwrap();
    let send = |kind: &str, id: &str| {
        let res = c
            .transfer_remote_records(vec![id.to_owned()], kind, false)
            .unwrap();
        assert_eq!(res.transferred, 1, "{kind} failed: {}", res.message);
    };
    // A real outbound pairing cannot forward data kept for a third computer.
    let other = ow_db::HistoryRepository::new(c.database().clone())
        .insert(ow_db::NewHistoryEntry {
            raw_text: "For a different device".into(),
            metadata_json: Some(json!({"origin_device_id":"another-device"}).to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        c.transfer_remote_records(vec![other.id], "dictation", false)
            .unwrap()
            .transferred,
        0
    );
    let note = c
        .save_scratchpad_entry("Shared".into(), "A shared sentence".into())
        .unwrap();
    // The active text must survive a real Python host round trip along with
    // the inactive edit, even when Python's text and raw_text are identical.
    let history = ow_db::HistoryRepository::new(c.database().clone());
    history
        .update(
            &note.id,
            ow_db::HistoryUpdate {
                cleaned_text: Some(Some("A shared sentence.".into())),
                metadata_json: Some(Some(
                    json!({"source_name":"Quick Record · Notes"}).to_string(),
                )),
                ..Default::default()
            },
        )
        .unwrap();
    c.update_history_entry(
        &note.id,
        openwhisper_app_lib::controller::UiHistoryEntryPatch {
            version: Some(ow_db::history::TranscriptVersion::Original),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    send("dictation", &note.id);
    assert!(c.delete_history_entry(&note.id).unwrap());
    let brought = c.bring_back_remote_dictations().unwrap();
    assert_eq!(brought.returned, 1, "{}", brought.message);
    assert_eq!(
        c.get_history_entry(&note.id).unwrap().unwrap().text,
        "A shared sentence"
    );
    let restored = c.get_history_entry(&note.id).unwrap().unwrap();
    assert_eq!(
        restored.version,
        Some(ow_db::history::TranscriptVersion::Original)
    );
    assert_eq!(restored.ai_text.as_deref(), Some("A shared sentence."));
    assert_eq!(
        restored.source_name.as_deref(),
        Some("Quick Record · Notes")
    );
    let again = c.bring_back_remote_dictations().unwrap();
    assert_eq!(again.returned, 0);
    assert!(again.message.contains("No new dictations"));
    let guide = c.start_walkthrough("Printer".into()).unwrap();
    assert!(
        c.transfer_remote_records(vec![guide.id.clone()], "walkthrough", false)
            .is_err()
    );
    c.capture_walkthrough_shot(&guide.id, None).unwrap();
    c.stop_walkthrough(&guide.id).unwrap();
    send("walkthrough", &guide.id);
    h.speech.push_response(Ok(Transcript {
        text: "A meeting segment".into(),
        ..Default::default()
    }));
    let meeting = c.start_meeting("Daily review".into(), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.2; 32000],
        start_s: 0.,
        end_s: 2.
    }));
    c.stop_meeting(&meeting.id).await.unwrap();
    send("meeting", &meeting.id);
    let expected = json!({"owner":pairing.device_id,"dictation":note.id,"meeting":meeting.id,"walkthrough":guide.id});
    let mut input = peer.stdin.take().unwrap();
    writeln!(input, "{expected}").unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "seeded");

    use ow_core::host_records::HostedKind::{Dictation, Meeting};
    let list = c
        .list_paired_records(Dictation, "", 500)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(list.dictations.len(), 2);
    let kept = list.dictations.iter().find(|d| d.id == note.id).unwrap();
    assert_eq!(kept.version, restored.version);
    assert_eq!(kept.ai_text, restored.ai_text);
    assert!(
        list.dictations
            .iter()
            .all(|d| d.app_context.is_none() && d.audio_path.is_none() && d.reference.is_none())
    );
    assert_eq!(list.recordings, ["native"]);
    let scope = &list.scope;
    let filtered = c
        .list_paired_records(Dictation, "Native", 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(filtered.dictations.len(), 1);
    assert_eq!(filtered.dictations[0].id, "native");
    assert!(c.get_history_entry("native").unwrap().is_none());
    assert!(c.paired_audio(scope, Dictation, "private").await.is_err());
    let wav = c.paired_audio(scope, Dictation, "native").await.unwrap();
    assert_eq!(
        ow_audio::read_wav_as_16k_mono_i16(&wav).unwrap().len(),
        4000
    );
    let again = c.paired_audio(scope, Dictation, "native").await.unwrap();
    assert!(Arc::ptr_eq(&wav, &again));
    let path = wav.to_path_buf();
    drop((again, wav));
    assert!(
        c.delete_paired_record("stale", Dictation, "native")
            .await
            .is_err()
    );
    assert!(
        c.delete_paired_record(scope, Dictation, "native")
            .await
            .unwrap()
    );
    assert!(!path.exists());
    assert!(
        c.delete_paired_record(scope, Dictation, &note.id)
            .await
            .unwrap()
    );
    assert_eq!(
        c.get_history_entry(&note.id).unwrap().unwrap().text,
        "A shared sentence"
    );

    let list = c
        .list_paired_records(Meeting, "", 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(list.meetings.len(), 3);
    assert!(
        list.meetings
            .iter()
            .all(|m| m.reference.is_none() && m.audio_path.is_none())
    );
    assert!(c.delete_meeting(&meeting.id).unwrap());
    let preview = c.get_paired_meeting(scope, &meeting.id).await.unwrap();
    assert_eq!(preview.detail.title, "Daily review");
    assert_eq!(preview.detail.segments[0].text, "A meeting segment");
    assert!(!preview.has_audio);
    assert!(c.list_meetings().unwrap().is_empty());
    let local = c
        .checkout_paired_meeting(scope, &meeting.id, false, false)
        .await
        .unwrap();
    assert_ne!(local.id, meeting.id);
    assert!(!local.has_audio);
    assert_eq!(local.segments[0].text, "A meeting segment");
    let rename = serde_json::from_value(json!({"title":"My edited review"})).unwrap();
    c.update_meeting(&local.id, rename).unwrap().unwrap();
    assert_eq!(
        c.checkout_paired_meeting(scope, &meeting.id, false, false)
            .await
            .unwrap()
            .title,
        "My edited review"
    );
    assert_eq!(
        c.get_paired_meeting(scope, &meeting.id)
            .await
            .unwrap()
            .detail
            .title,
        "Daily review"
    );
    let chunked = c.get_paired_meeting(scope, "chunk-only").await.unwrap();
    assert!(chunked.has_audio);
    let mixed = c.paired_audio(scope, Meeting, "chunk-only").await.unwrap();
    let reference =
        ow_audio::read_wav_as_16k_mono_i16(&tmp.path().join("expected-mix.wav")).unwrap();
    let pcm = ow_audio::read_wav_as_16k_mono_i16(&mixed).unwrap();
    assert_eq!(pcm.len(), 163_000);
    assert_eq!(pcm[160_000], -101);
    assert!(pcm == reference, "Rust and Python playback differ");
    let replay = c.paired_audio(scope, Meeting, "chunk-only").await.unwrap();
    assert!(Arc::ptr_eq(&mixed, &replay));
    let checked = c
        .checkout_paired_meeting(scope, "chunk-only", true, false)
        .await
        .unwrap();
    let checked_wav = std::path::PathBuf::from(checked.audio_path.unwrap());
    writeln!(input, "remove-chunk").unwrap();
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "removed");
    assert!(c.paired_audio(scope, Meeting, "chunk-only").await.is_err());
    assert!(ow_audio::read_wav_as_16k_mono_i16(&checked_wav).unwrap() == reference);
    assert!(
        !c.get_paired_meeting(scope, "chunk-only")
            .await
            .unwrap()
            .has_audio
    );
    assert!(
        c.delete_paired_record(scope, Meeting, "chunk-only")
            .await
            .unwrap()
    );
    let native = c.get_paired_meeting(scope, "audio-only").await.unwrap();
    assert!(native.has_audio);
    let wav = c.paired_audio(scope, Meeting, "audio-only").await.unwrap();
    if std::env::var("OW_TEST_LARGE_RECORD").as_deref() == Ok("1") {
        assert_eq!(wav.metadata().unwrap().len(), 288_000_044);
        let track = c
            .audio_playback_play(&wav.to_string_lossy(), 8_999_000)
            .unwrap();
        assert_eq!(track.duration_ms, 9_000_000);
        assert_eq!(track.position_ms, 8_999_000);
        c.audio_playback_stop();
    } else {
        assert_eq!(
            ow_audio::read_wav_as_16k_mono_i16(&wav).unwrap().len(),
            8000
        );
    }
    assert!(
        c.delete_paired_record(scope, Meeting, "audio-only")
            .await
            .unwrap()
    );
    assert!(
        c.delete_paired_record(scope, Meeting, &meeting.id)
            .await
            .unwrap()
    );
    assert!(
        c.list_paired_records(Meeting, "", 100)
            .await
            .unwrap()
            .unwrap()
            .meetings
            .is_empty()
    );
    writeln!(input, "deleted").unwrap();
    assert!(peer.wait().unwrap().success());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires local Python OpenWhisper, temporary loopback databases only"]
async fn python_client_uploads_walkthrough_and_checks_rust_export() {
    let tmp = tempfile::tempdir().unwrap();
    let h = common::make_harness(vec![], true);
    let c = Arc::new(h.controller);
    c.servers().set_port_overrides(ServerPortOverrides {
        remote_host_port: Some(0),
        ..Default::default()
    });
    let host = c.set_remote_host_mode(true).await.unwrap();
    c.servers().set_remote_host_keep_records(true);
    let code = c.generate_remote_pair_code().unwrap();
    let mut peer = python(tmp.path(), "upload")
        .arg(host.host_bind_port.to_string())
        .arg(code.code)
        .arg("--wait-for-move")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(peer.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let received: Value = serde_json::from_str(&line).expect("Python client uploads finished");
    let root = c
        .save_folders()
        .captures
        .join("devices")
        .join(received["owner"].as_str().unwrap());
    let dir = root.join(received["id"].as_str().unwrap());
    assert_eq!(
        std::fs::read(dir.join("shot-1.png")).unwrap(),
        b"synthetic".repeat(150000)
    );
    assert!(root.join("owner.json").is_file());
    assert!(!dir.join("audio.wav").exists());
    assert!(c.list_walkthroughs().is_empty());
    let owner = received["owner"].as_str().unwrap();
    let entries = c.query_history(Default::default()).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.text, "Check the room");
    assert_eq!(entry.source_name.as_deref(), Some("Quick Record · Email"));
    assert_eq!(
        entry.origin_device_name.as_deref(),
        Some("Python record client")
    );
    assert!(entry.reference.is_none() && entry.app_context.is_none());
    assert_ne!(entry.id, "note-1");
    let filter = openwhisper_app_lib::controller::UiHistoryQuery {
        search: Some("record client".into()),
        ..Default::default()
    };
    assert_eq!(c.query_history(filter).unwrap(), entries);
    assert!(
        c.query_history(openwhisper_app_lib::controller::UiHistoryQuery {
            local_only: true,
            ..Default::default()
        })
        .unwrap()
        .is_empty()
    );
    let meetings = c.list_meetings().unwrap();
    assert_eq!(meetings.len(), 1);
    let summary = &meetings[0];
    assert_eq!(summary.title, "Client meeting");
    let photos = c.list_meeting_screenshots(&summary.id).unwrap();
    assert_eq!(photos.len(), 1);
    assert_eq!(photos[0].seconds, 7);
    assert_eq!(photos[0].id, "a".repeat(32));
    assert!(
        c.read_meeting_screenshot(&summary.id, &photos[0].id)
            .unwrap()
            .starts_with(b"\x89PNG")
    );
    assert_eq!(summary.origin_device_name, entry.origin_device_name);
    assert!(summary.reference.is_none());
    assert_eq!(summary.word_count, 3);
    assert!(c.meetings_repo().get(&summary.id).unwrap().is_none());
    let detail = c.get_meeting_detail(&summary.id).unwrap().unwrap();
    assert_eq!(detail.segments.len(), 1);
    assert_eq!(detail.segments[0].text, "Booking the room");
    assert!(
        ow_db::HistoryRepository::new(c.database().clone())
            .get(&entry.id)
            .unwrap()
            .is_none()
    );
    let dest = h._temp.path().join("custom-host");
    let state = c
        .set_host_folder(ow_remote::host_folders::HostFolderChange {
            device_id: Some(owner.to_string()),
            path: dest.display().to_string(),
            move_existing: true,
        })
        .unwrap();
    assert_eq!(state.moved, 3);
    let moved = c.get_meeting_detail(&summary.id).unwrap().unwrap();
    assert_eq!(
        c.meeting_audio_folder(&summary.id).unwrap(),
        dest.join("meetings/meeting-001/audio")
    );
    assert!(c.meeting_audio_folder("../not-a-meeting").is_err());
    assert_eq!(
        Path::new(moved.audio_path.as_deref().unwrap()),
        dest.join("meetings/meeting-001/audio/mic_session.wav")
    );
    let computer = state
        .computers
        .iter()
        .find(|c| c.device_id == owner)
        .unwrap();
    assert!(computer.custom);
    assert_eq!(computer.records, 3);
    assert_eq!(computer.name, "Python record client");
    assert!(!dir.exists());
    assert!(dest.join("recordings/note-1/record.json").is_file());
    assert!(
        dest.join("meetings/meeting-001/audio/mic_session.wav")
            .is_file()
    );
    assert!(
        dest.join("captures")
            .join(received["id"].as_str().unwrap())
            .join("shot-1.png")
            .is_file()
    );
    let file = common::make_test_paths(h._temp.path()).settings_file();
    let persisted: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(
        persisted["remote_host_client_directories"][owner],
        json!(dest)
    );
    writeln!(peer.stdin.take().unwrap(), "moved").unwrap();
    assert!(peer.wait().unwrap().success());
    c.set_remote_host_mode(false).await.unwrap();

    // The portable backup contains the records in per-device folders, never the
    // host's local path, pairing, staging files or unrelated files on the drive.
    std::fs::write(dest.join("private.txt"), "not a record").unwrap();
    let archive = c.paths().backups_dir.join("with-remote.owbackup");
    let full = c.create_backup(Some(archive.clone()), true).unwrap();
    assert!(
        !full
            .members
            .iter()
            .any(|m| m.path.contains("private.txt") || m.path.contains("remote_records/"))
    );
    let light = c
        .create_backup(
            Some(c.paths().backups_dir.join("without-remote.owbackup")),
            false,
        )
        .unwrap();
    assert!(!light.members.iter().any(|m| m.path.contains("/devices/")));
    let light_root = tempfile::tempdir().unwrap();
    let light_backup = c.paths().backups_dir.join("without-remote.owbackup");
    ow_db::backup::stage_restore(&light_backup, light_root.path()).unwrap();
    ow_db::backup::apply_staged_restore(light_root.path())
        .unwrap()
        .unwrap();
    let db_path = common::make_test_paths(light_root.path()).database_file();
    assert!(db_path.is_file());
    let stripped = ow_db::Database::open(db_path).unwrap();
    let all = ow_db::OriginFilter::All;
    assert!(
        ow_db::HistoryRepository::new(stripped.clone())
            .list_by_origin(&Default::default(), all)
            .unwrap()
            .entries
            .is_empty()
    );
    let meetings = ow_db::MeetingsRepository::new(stripped);
    assert!(
        meetings
            .list_by_origin(&Default::default(), all)
            .unwrap()
            .is_empty()
    );
    assert!(meetings.list_segments(&summary.id).unwrap().is_empty());
    assert!(
        meetings
            .search_all_by_origin("Booking", &Default::default(), all)
            .unwrap()
            .is_empty()
    );
    let recovery = common::make_harness(vec![], true);
    let restored = &recovery._temp;
    ow_db::backup::stage_restore(&archive, restored.path()).unwrap();
    ow_db::backup::apply_staged_restore(restored.path())
        .unwrap()
        .unwrap();
    let restored_settings =
        std::fs::read_to_string(restored.path().join("openwhisper_settings.json")).unwrap();
    assert!(!restored_settings.contains("custom-host"));
    let paths = common::make_test_paths(restored.path());
    let restored_store = ow_remote::HostRecordStore::on_disk(paths.data_dir.join("remote_records"))
        .with_save_folders(move || {
            ow_remote::host_folders::HostFolders::from_settings(&paths, &Default::default())
        });
    assert_eq!(restored_store.usage()[owner].count, 3);
    assert!(
        restored
            .path()
            .join("meetings/devices")
            .join(owner)
            .join("meeting-001/audio/mic_session.wav")
            .is_file()
    );
    let screenshot = restored
        .path()
        .join("captures/devices")
        .join(owner)
        .join(received["id"].as_str().unwrap())
        .join("shot-1.png");
    assert_eq!(
        std::fs::read(screenshot).unwrap(),
        b"synthetic".repeat(150000)
    );
    // A real restart reconciles these folders before the desktop opens.
    let folders = ow_remote::host_folders::HostFolders::from_settings(
        recovery.controller.paths(),
        &Default::default(),
    );
    ow_db::host_index::apply(
        recovery.controller.database(),
        ow_core::host_records::HostIndexChange::Snapshot(folders.index_files()),
    )
    .unwrap();
    assert_eq!(
        recovery
            .controller
            .query_history(Default::default())
            .unwrap()
            .len(),
        1
    );
    check_recovery(Arc::new(recovery.controller), tmp.path(), owner, false).await;
    assert!(c.delete_history_entry(&entry.id).unwrap());
    assert!(!dest.join("recordings/note-1").exists());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
    assert!(c.delete_meeting(&summary.id).unwrap());
    assert!(c.meeting_audio_folder(&summary.id).is_err());
    assert!(c.list_meetings().unwrap().is_empty());
    assert_eq!(
        c.host_folders()
            .computers
            .iter()
            .find(|v| v.device_id == owner)
            .unwrap()
            .records,
        1
    );
}

async fn check_recovery(
    c: Arc<openwhisper_app_lib::controller::AppController>,
    client: &Path,
    owner: &str,
    python_backup: bool,
) {
    let before = c.list_meetings().unwrap().pop().unwrap();
    let state = c.host_folders();
    assert_eq!(state.computers.len(), 1);
    let former = &state.computers[0];
    assert!(!former.paired && former.assigned_to.is_none());
    assert_eq!(former.name, "Python record client");
    assert_eq!(
        former.counts.values().sum::<usize>(),
        if python_backup { 2 } else { 3 }
    );
    let meeting = c
        .paths()
        .meetings_dir
        .join("devices")
        .join(owner)
        .join("meeting-001");
    let audio = meeting.join("audio/mic_session.wav");
    let wav = std::fs::read(&audio).unwrap();
    c.servers().set_port_overrides(ServerPortOverrides {
        remote_host_port: Some(0),
        ..Default::default()
    });
    let host = c.set_remote_host_mode(true).await.unwrap();
    c.servers().set_remote_host_keep_records(true);
    let mut peer = python(client, "recover")
        .arg(host.host_bind_port.to_string())
        .arg(c.generate_remote_pair_code().unwrap().code)
        .arg(owner)
        .args(python_backup.then_some("--python-backup"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = peer.stdin.take().unwrap();
    let mut output = BufReader::new(peer.stdout.take().unwrap()).lines();
    let selected = output.next().unwrap().unwrap();
    writeln!(input, "{}", c.generate_remote_pair_code().unwrap().code).unwrap();
    let other = output.next().unwrap().unwrap();
    assert_ne!(selected, other);
    assert_eq!(output.next().unwrap().unwrap(), "private");
    let state = c.recover_host_records(owner, &selected).unwrap();
    assert_eq!(
        state
            .computers
            .iter()
            .find(|c| c.device_id == owner)
            .unwrap()
            .assigned_to
            .as_ref(),
        Some(&selected)
    );
    assert!(c.recover_host_records(owner, &other).is_err());
    writeln!(input, "assigned").unwrap();
    assert!(peer.wait().unwrap().success());
    let updated: Value =
        serde_json::from_slice(&std::fs::read(meeting.join("record.json")).unwrap()).unwrap();
    assert_eq!(updated["origin_device_id"], owner);
    assert_eq!(updated["session"]["title"], "Recovered review");
    let after = c.get_meeting_detail(&before.id).unwrap().unwrap();
    assert_eq!(after.title, "Recovered review");
    assert_eq!(after.segments.len(), 1);
    assert_eq!(c.list_meetings().unwrap().len(), 1);
    assert_eq!(std::fs::read(audio).unwrap(), wav);
    c.set_remote_host_mode(false).await.unwrap();
    let persisted: Value =
        serde_json::from_slice(&std::fs::read(c.paths().settings_file()).unwrap()).unwrap();
    let entries = persisted["remote_host_devices"].as_array().unwrap();
    assert_eq!(
        entries.iter().find(|d| d["id"] == selected).unwrap()["record_owner_ids"],
        json!([owner])
    );
    assert!(entries.iter().find(|d| d["id"] == other).unwrap()["record_owner_ids"].is_null());
    c.revoke_remote_client(&selected);
    assert!(
        c.host_folders()
            .computers
            .iter()
            .find(|d| d.device_id == owner)
            .unwrap()
            .assigned_to
            .is_none()
    );
    assert!(c.recover_host_records(owner, &selected).is_err());
    c.recover_host_records(owner, &other).unwrap();
    c.set_remote_host_mode(true).await.unwrap();
    let registry = c.servers().remote_registry().unwrap();
    assert_eq!(registry.get(&other).unwrap().record_owner_ids, vec![owner]);
    assert!(registry.get(&selected).is_none());
    c.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires local Python OpenWhisper, temporary loopback databases only"]
async fn recover_native_python_backups_and_directory_import() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    assert!(python(&source, "backup").status().unwrap().success());
    let original = std::fs::read(source.join("openwhisper.db")).unwrap();
    let original_audio = source.join("recordings/devices/old-device/voice.wav");
    let original_wav = std::fs::read(&original_audio).unwrap();
    for mode in ["full", "text", "import"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_owned();
        if mode == "import" {
            ow_db::import_and_apply(&source, &root, &Default::default()).unwrap();
        } else {
            ow_db::stage_restore(tmp.path().join(format!("{mode}.owbackup")), &root).unwrap();
            ow_db::apply_staged_restore(&root).unwrap().unwrap();
        }
        let db_path = common::make_test_paths(&root).database_file();
        let (audio, _) = ow_audio::FakeAudioBackend::manual(16_000, 1);
        let harness = common::with_test_profile(temp, vec![], true, audio, None);
        let c = Arc::new(harness.controller);
        let entries = c.query_history(Default::default()).unwrap();
        assert_eq!(entries.len(), 2);
        let note = entries.iter().find(|e| e.text == "Check the room").unwrap();
        assert_eq!(
            note.origin_device_name.as_deref(),
            Some("Python record client")
        );
        assert!(note.reference.is_none() && note.app_context.is_none());
        let meetings = c.list_meetings().unwrap();
        assert_eq!(meetings.len(), 1);
        let meeting = c.get_meeting_detail(&meetings[0].id).unwrap().unwrap();
        assert_eq!(meeting.segments[0].text, "Booking the room");
        assert!(c.meetings_repo().get(&meetings[0].id).unwrap().is_none());
        let dir = root.join("meetings/devices/old-device/meeting-001");
        let doc = std::fs::read_to_string(dir.join("record.json")).unwrap();
        for key in [
            "host_token",
            "guest_token",
            "private.txt",
            "spool_dir",
            "secret-host",
            "secret-guest",
        ] {
            assert!(!doc.contains(key));
        }
        assert!(!dir.join("audio/private.txt").exists());
        if mode == "text" {
            assert!(note.audio_path.is_none() && meeting.audio_path.is_none());
            assert!(!dir.join("audio").exists());
        } else {
            assert_eq!(
                std::fs::read(note.audio_path.as_ref().unwrap()).unwrap(),
                original_wav
            );
            for path in [&note.audio_path, &meeting.audio_path] {
                let playback = c.audio_playback_play(path.as_deref().unwrap(), 0).unwrap();
                assert_eq!(playback.duration_ms, 250);
                c.audio_playback_stop();
            }
        }
        if mode == "import" {
            // Remove only the imported link to the complete track. The host
            // can still play the indexed chunks without changing the bundle.
            std::fs::remove_file(dir.join("audio/mic_session.wav")).unwrap();
            let detail = c.get_meeting_detail(&meetings[0].id).unwrap().unwrap();
            assert!(detail.audio_path.is_none() && detail.has_audio);
            assert!(c.play_meeting_audio(&meetings[0].id).unwrap());
            assert_eq!(c.audio_playback_state().duration_ms, 250);
            c.audio_playback_stop();
            assert!(!dir.join("audio/playback.wav").exists());
        }
        if mode == "full" {
            let client = tempfile::tempdir().unwrap();
            check_recovery(c.clone(), client.path(), "old-device", true).await;
        }
        assert!(c.delete_history_entry(&note.id).unwrap());
        assert!(c.delete_meeting(&meetings[0].id).unwrap());
        assert!(!dir.exists());
        assert!(!root.join("recordings/devices/old-device/note-1").exists());
        drop(c);
        let db = ow_db::Database::open(db_path).unwrap();
        let remaining = ow_db::HistoryRepository::new(db.clone())
            .list_by_origin(&Default::default(), ow_db::OriginFilter::All)
            .unwrap();
        assert_eq!(remaining.entries.len(), 1);
        assert_eq!(remaining.entries[0].id, "local");
        assert!(
            ow_db::MeetingsRepository::new(db)
                .list_by_origin(&Default::default(), ow_db::OriginFilter::All)
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(std::fs::read(&original_audio).unwrap(), original_wav);
    assert_eq!(
        std::fs::read(source.join("openwhisper.db")).unwrap(),
        original
    );
}
