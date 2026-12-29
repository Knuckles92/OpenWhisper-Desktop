use std::fs;
use std::path::Path;

use ow_core::{AppIdentity, AppPaths, AppSettings, MapEnv, TargetOs};
use ow_remote::walkthrough_records::CaptureFolders;
use ow_remote::{HostRecordStore, PairedDevice};
use serde_json::json;

fn computer(id: &str) -> PairedDevice {
    PairedDevice {
        id: id.into(),
        name: "Laptop".into(),
        token_sha256: "0".repeat(64),
        paired_at: "2026-12-14T00:00:00+00:00".into(),
        last_seen: "2026-12-14T00:00:00+00:00".into(),
        via: "code".into(),
        paired_name: None,
        record_owner_ids: vec![],
    }
}

fn guide(base: &Path, id: &str, title: &str) {
    let folder = base.join(id);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("walkthrough.json"), br#"{"sections":[]}"#).unwrap();
    fs::write(folder.join("walkthrough.md"), format!("# {title}")).unwrap();
}

#[test]
fn python_folder_overrides_preserve_older_copies_and_scope_removal_by_computer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = MapEnv::new().with_var("OPENWHISPER_DATA_DIR", root.to_string_lossy());
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::current());
    let custom = root.join("laptop/captures");
    let main = root.join("host/dev1/captures");
    let legacy = paths.walkthroughs_dir.join("devices/dev1");
    assert!(legacy.starts_with(root));
    guide(&custom, "new", "Laptop");
    guide(&main, "intermediate", "Previous location");
    guide(&legacy, "legacy", "Legacy");
    guide(&paths.walkthroughs_dir, "local", "Local");
    fs::write(
        custom.join("owner.json"),
        br#"{"id":"dev1","name":"Laptop"}"#,
    )
    .unwrap();
    fs::write(custom.join("other.txt"), "unrelated").unwrap();
    let settings: AppSettings = serde_json::from_value(json!({
        "remote_host_save_directory":root.join("host"),
        "remote_host_client_directories":{"dev1":root.join("laptop"),"dev2":root.join("laptop")}
    }))
    .unwrap();
    let local = paths.walkthroughs_dir.clone();
    let store = HostRecordStore::on_disk(root.join("transfer"))
        .with_walkthroughs(move || CaptureFolders::from_settings(&paths, &settings));
    let request = json!({"kind":"walkthrough"});
    let call = |op, id| store.handle(op, &request, &[], &computer(id)).unwrap();
    let list = call("records_list", "dev1");
    assert_eq!(list["records"].as_array().unwrap().len(), 3);
    assert_eq!(call("records_list", "dev2")["records"], json!([]));
    assert_eq!(call("records_clear", "dev2")["deleted"], 0);
    assert_eq!(call("records_clear", "dev1")["deleted"], 3);
    assert_eq!(call("records_list", "dev1")["records"], json!([]));
    assert!(local.join("local/walkthrough.json").is_file());
    assert!(custom.join("owner.json").is_file());
    assert!(custom.join("other.txt").is_file());
}

use ow_remote::RemoteError;
use ow_remote::host_folders::{HostFolderChange, HostFolders};
use std::sync::{Arc, RwLock};

fn upload(store: &HostRecordStore, owner: &str, kind: &str, id: &str) {
    let device = computer(owner);
    let header = json!({"kind":kind,"record_id":id});
    let data = serde_json::to_vec(&json!({"kind":kind,"id":id,"text":"A saved record"})).unwrap();
    let mut begin = header.clone();
    begin["files"] = json!(1);
    begin["bytes"] = json!(data.len());
    store.handle("records_begin", &begin, &[], &device).unwrap();
    let mut put = header.clone();
    put["size"] = json!(data.len());
    put["offset"] = json!(0);
    put["sha256"] = json!(ow_remote::sha256_bytes(&data));
    put["name"] = json!("record.json");
    store.handle("records_put", &put, &data, &device).unwrap();
    store
        .handle("records_commit", &header, &[], &device)
        .unwrap();
}

fn folder_change(id: Option<&str>, path: &Path, move_existing: bool) -> HostFolderChange {
    HostFolderChange {
        device_id: id.map(str::to_owned),
        path: path.to_string_lossy().into_owned(),
        move_existing,
    }
}

fn configured_store(paths: &AppPaths, settings: &Arc<RwLock<AppSettings>>) -> HostRecordStore {
    let paths = paths.clone();
    let settings = Arc::clone(settings);
    HostRecordStore::on_disk(paths.data_dir.join("remote_records"))
        .with_save_folders(move || HostFolders::from_settings(&paths, &settings.read().unwrap()))
}

#[test]
fn host_locations_are_scoped_and_cleaning_only_removes_transfer_scratch_space() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::for_data_dir(&temp.path().join("data"), AppIdentity::openwhisper());
    let custom = temp.path().join("desk");
    fs::create_dir_all(&custom).unwrap();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(paths.database_file(), b"snapshot").unwrap();
    let settings = Arc::new(RwLock::new(
        serde_json::from_value(json!({
            "remote_host_client_directories": {"desk": custom},
        }))
        .unwrap(),
    ));
    let store = configured_store(&paths, &settings);
    let device = computer("desk");
    upload(&store, "desk", "dictation", "saved");
    let header = json!({"kind":"dictation", "record_id":"saved"});
    store.handle("records_open", &header, &[], &device).unwrap();
    store
        .handle(
            "records_begin",
            &json!({
                "kind":"dictation","record_id":"pending","files":1,"bytes":99
            }),
            &[],
            &device,
        )
        .unwrap();
    let scratch = paths.data_dir.join("remote_records");
    let unrelated = scratch.join("staging/desk/dictation/unrelated");
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("keep"), b"unrelated").unwrap();
    let state = store.folder_state(&paths, &settings.read().unwrap());
    let location = |name| state.locations.iter().find(|row| row.kind == name).unwrap();
    assert_eq!(location("temporary").count, 2);
    assert!(location("temporary").bytes > 0);
    assert_eq!(location("dictation").count, 1);
    assert_eq!(location("database").bytes, 8);
    assert_eq!(
        state.folder_to_open(&location("database").path).unwrap(),
        paths.data_dir
    );
    assert_eq!(
        state.folder_to_open(&location("temporary").path).unwrap(),
        scratch
    );
    assert_eq!(
        state.folder_to_open(&state.computers[0].folder).unwrap(),
        custom
    );
    assert!(
        state
            .folder_to_open(&temp.path().to_string_lossy())
            .is_err()
    );
    assert!(state.folder_to_open("").is_err());
    let gate = store.gate();
    let pause = gate.pause(std::time::Duration::ZERO).unwrap();
    assert!(store.clean_temporary().is_err());
    drop(pause);
    let removed = store.clean_temporary().unwrap();
    assert_eq!(removed.count, 2);
    assert_eq!(removed.bytes, location("temporary").bytes);
    assert_eq!(store.clean_temporary().unwrap().count, 0);
    assert_eq!(fs::read(unrelated.join("keep")).unwrap(), b"unrelated");
    assert_eq!(fs::read(paths.database_file()).unwrap(), b"snapshot");
    assert_eq!(store.usage()["desk"].count, 1);
    store.handle("records_open", &header, &[], &device).unwrap();
}

#[test]
fn free_space_is_checked_on_both_volumes_for_only_the_remaining_upload() {
    const MARGIN: u64 = 1 << 30;
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::for_data_dir(&temp.path().join("data"), AppIdentity::openwhisper());
    let staging = paths.data_dir.join("remote_records");
    let external = temp.path().join("external");
    fs::create_dir_all(&staging).unwrap();
    fs::create_dir_all(&external).unwrap();
    let destination = external.join("new-client-folder");
    let settings = Arc::new(RwLock::new(
        serde_json::from_value(json!({
            "remote_host_client_directories":{"desk":destination},
        }))
        .unwrap(),
    ));
    let space = Arc::new(RwLock::new((MARGIN + 99, MARGIN + 100)));
    let fake = space.clone();
    let store = configured_store(&paths, &settings).with_available_space(move |dir| {
        let (host, client) = *fake.read().unwrap();
        if dir.starts_with(&staging) {
            Ok(host)
        } else {
            assert_eq!(dir, external);
            Ok(client)
        }
    });
    assert_eq!(store.usable_free_bytes(), Some(99));
    let device = computer("desk");
    let begin = |kind: &str| {
        store.handle(
            "records_begin",
            &json!({"kind":kind,"record_id":"partial","files":1,"bytes":100}),
            &[],
            &device,
        )
    };
    let low = begin("meeting").unwrap_err();
    assert!(low.to_string().contains("on the host"));
    assert!(matches!(low, RemoteError::Request { code: None, .. }));
    *space.write().unwrap() = (MARGIN + 100, MARGIN + 99);
    for kind in ["dictation", "meeting", "walkthrough"] {
        let low = begin(kind).unwrap_err();
        assert!(low.to_string().contains("in the client's save folder"));
        assert!(matches!(low, RemoteError::Request { code: None, .. }));
    }
    assert!(!destination.exists());
    assert!(!paths.data_dir.join("remote_records/staging").exists());
    *space.write().unwrap() = (MARGIN + 100, MARGIN + 100);
    begin("meeting").unwrap();
    let put = json!({"kind":"meeting", "record_id":"partial", "name":"audio/clip.wav",
        "size":100,"offset":0,"sha256":ow_remote::sha256_bytes(&[2;100])});
    store
        .handle("records_put", &put, &[2; 60], &device)
        .unwrap();
    *space.write().unwrap() = (MARGIN + 39, MARGIN + 40);
    assert!(begin("meeting").is_err());
    *space.write().unwrap() = (MARGIN + 40, MARGIN + 39);
    assert!(begin("meeting").is_err());
    *space.write().unwrap() = (MARGIN + 40, MARGIN + 40);
    assert_eq!(begin("meeting").unwrap()["received"]["audio/clip.wav"], 60);
}

#[test]
fn a_missing_disk_metric_only_blocks_an_upload_on_the_staging_volume() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::for_data_dir(&temp.path().join("data"), AppIdentity::openwhisper());
    let external = temp.path().join("external");
    fs::create_dir_all(&external).unwrap();
    let settings = Arc::new(RwLock::new(
        serde_json::from_value(json!({
            "remote_host_save_directory":external,
        }))
        .unwrap(),
    ));
    let begin = |store: &HostRecordStore| {
        store.handle(
            "records_begin",
            &json!({"kind":"dictation","record_id":"example","files":1,"bytes":123}),
            &[],
            &computer("desk"),
        )
    };
    let store = configured_store(&paths, &settings)
        .with_available_space(|_| Err(std::io::Error::other("missing")));
    let failed = begin(&store).unwrap_err();
    assert!(matches!(failed, RemoteError::Request { code: None, .. }));
    let store = store.with_available_space(move |dir| {
        if dir.starts_with(&external) {
            Err(std::io::Error::other("missing"))
        } else {
            Ok(u64::MAX)
        }
    });
    begin(&store).unwrap();
}

#[test]
fn space_for_updates_is_checked_where_the_existing_record_will_be_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::for_data_dir(&temp.path().join("data"), AppIdentity::openwhisper());
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    let settings = Arc::new(RwLock::new(
        serde_json::from_value(json!({
            "remote_host_save_directory":old,
        }))
        .unwrap(),
    ));
    let store = configured_store(&paths, &settings).with_available_space(|_| Ok(u64::MAX));
    upload(&store, "original", "dictation", "note");
    *settings.write().unwrap() = serde_json::from_value(json!({
        "remote_host_save_directory":new,
        "rust_previous_host_directories":{"original":[old.join("original")]},
    }))
    .unwrap();
    let store =
        store.with_available_space(move |dir| Ok(if dir.starts_with(&old) { 0 } else { u64::MAX }));
    let mut device = computer("repaired");
    device.record_owner_ids = vec!["original".into()];
    let begin = |id: &str| {
        store.handle(
            "records_begin",
            &json!({"kind":"dictation","record_id":id,"files":1,"bytes":123}),
            &[],
            &device,
        )
    };
    let failure = begin("note").unwrap_err();
    assert!(failure.to_string().contains("in the client's save folder"));
    begin("new-record").unwrap();
    assert!(!new.exists());
}

#[test]
fn host_changes_move_only_owned_bundles_and_keep_previous_locations_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = MapEnv::new().with_var("OPENWHISPER_DATA_DIR", root.join("data").to_string_lossy());
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::current());
    assert!(paths.data_dir.starts_with(root));
    let settings = Arc::new(RwLock::new(AppSettings::default()));
    settings.write().unwrap().remote.remote_host_devices =
        vec![json!(computer("desk")), json!(computer("laptop"))];
    let old_store = HostRecordStore::on_disk(paths.data_dir.join("remote_records"));
    upload(&old_store, "desk", "dictation", "old");
    let store = configured_store(&paths, &settings);
    let change = |id, dir: &Path, bring| {
        let snapshot = settings.read().unwrap().clone();
        store.change_folder(&paths, &snapshot, &folder_change(id, dir, bring), |next| {
            assert!(store.gate().is_paused());
            let mut saved = snapshot.clone();
            next.apply_to(&mut saved);
            *settings.write().unwrap() = serde_json::from_value(json!(saved)).unwrap();
            Ok(())
        })
    };
    let custom = root.join("laptop");
    let main = root.join("main");
    assert_eq!(change(Some("laptop"), &custom, false).unwrap(), 0);
    upload(&store, "laptop", "dictation", "note");
    upload(&store, "desk", "meeting", "review");
    guide(
        &paths.walkthroughs_dir.join("devices/desk"),
        "guide",
        "How to",
    );
    assert!(custom.join("recordings/note/record.json").is_file());
    assert_eq!(change(None, &main, true).unwrap(), 3);
    for folder in ["recordings/old", "meetings/review", "captures/guide"] {
        assert!(main.join("desk").join(folder).is_dir());
    }
    assert!(custom.join("recordings/note/record.json").is_file());
    assert!(change(Some("desk"), &custom, true).is_err());
    assert!(change(Some("desk"), &custom.join("nested"), true).is_err());
    assert!(change(Some("../desk"), &root.join("anything"), true).is_err());
    assert!(change(None, &paths.walkthroughs_dir, true).is_err());
    let new = root.join("other");
    assert_eq!(change(None, &new, false).unwrap(), 0);
    upload(&store, "desk", "dictation", "new");
    upload(&store, "desk", "dictation", "old");
    assert!(new.join("desk/recordings/new/record.json").is_file());
    assert!(!new.join("desk/recordings/old").exists());
    let restarted = configured_store(&paths, &settings);
    assert_eq!(restarted.usage()["desk"].count, 4);
    assert_eq!(restarted.usage()["laptop"].count, 1);
    let open = json!({"kind":"dictation","record_id":"old"});
    assert!(
        restarted
            .handle("records_open", &open, &[], &computer("desk"))
            .is_ok()
    );
    assert!(
        restarted
            .handle("records_open", &open, &[], &computer("laptop"))
            .is_err()
    );
    assert_eq!(change(Some("laptop"), Path::new(""), true).unwrap(), 1);
    assert!(new.join("laptop/recordings/note/record.json").is_file());
    assert_eq!(change(None, Path::new(""), true).unwrap(), 5);
    assert!(
        paths
            .recordings_dir
            .join("devices/desk/old/record.json")
            .is_file()
    );
    assert!(
        paths
            .meetings_dir
            .join("devices/desk/review/record.json")
            .is_file()
    );
    assert!(
        paths
            .walkthroughs_dir
            .join("devices/desk/guide/walkthrough.json")
            .is_file()
    );
    assert_eq!(restarted.delete_owner("desk").unwrap(), 4);
    assert_eq!(restarted.usage()["laptop"].count, 1);
}

#[test]
fn collisions_and_settings_failures_undo_moves_and_release_the_gate() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = MapEnv::new().with_var(
        "OPENWHISPER_DATA_DIR",
        root.join("config").to_string_lossy(),
    );
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::current());
    let settings = Arc::new(RwLock::new(AppSettings::default()));
    let store = configured_store(&paths, &settings);
    upload(&store, "desk", "dictation", "doc");
    upload(&store, "desk", "meeting", "review");
    let dest = root.join("full");
    let change = folder_change(Some("desk"), &dest, true);
    let snapshot = settings.read().unwrap().clone();
    let fail = store.change_folder(&paths, &snapshot, &change, |_| {
        assert!(dest.join("recordings/doc/record.json").is_file());
        assert!(dest.join("meetings/review/record.json").is_file());
        Err(RemoteError::InvalidInput("test settings failure".into()))
    });
    assert!(fail.unwrap_err().to_string().contains("settings failure"));
    assert!(!store.gate().is_paused());
    assert_eq!(store.usage()["desk"].count, 2);
    assert!(!dest.join("recordings/doc").exists());
    let collision = dest.join("meetings/review");
    fs::create_dir_all(&collision).unwrap();
    fs::write(dest.join("meetings/owner.json"), br#"{"id":"desk"}"#).unwrap();
    fs::write(collision.join("keep.txt"), b"unrelated").unwrap();
    assert!(
        store
            .change_folder(&paths, &snapshot, &change, |_| panic!(
                "must reject occupied path"
            ))
            .is_err()
    );
    assert_eq!(fs::read(collision.join("keep.txt")).unwrap(), b"unrelated");
    assert_eq!(store.usage()["desk"].count, 2);
    assert!(!dest.join("recordings/doc").exists());
    assert!(!store.gate().is_paused());
}

/// When TEMP and the build live on separate drives this exercises a real
/// cross-volume copy. Both ends are disposable and never touch the user's profile.
#[test]
fn moving_a_record_to_another_storage_volume_preserves_audio_and_undoes_failed_saves() {
    let temp = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let other = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
    let paths = AppPaths::for_data_dir(temp.path(), AppIdentity::openwhisper());
    let snapshot = AppSettings::default();
    let settings = Arc::new(RwLock::new(snapshot.clone()));
    let store = configured_store(&paths, &settings);
    let dest = other.path().join("client");
    let name = "recordings/doc/audio/recording.wav";
    let source = paths
        .recordings_dir
        .join("devices/desk/doc/audio/recording.wav");
    upload(&store, "desk", "dictation", "doc");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, b"RIFF0000WAVE").unwrap();
    let change = folder_change(Some("desk"), &dest, true);
    let result = store.change_folder(&paths, &snapshot, &change, |_| {
        assert_eq!(fs::read(dest.join(name)).unwrap(), b"RIFF0000WAVE");
        Err(RemoteError::InvalidInput("rollback".into()))
    });
    assert_eq!(result.unwrap_err().to_string(), "rollback");
    assert_eq!(fs::read(&source).unwrap(), b"RIFF0000WAVE");
    assert!(!dest.join(name).exists());
    let moved = store
        .change_folder(&paths, &snapshot, &change, |next| {
            next.apply_to(&mut settings.write().unwrap());
            Ok(())
        })
        .unwrap();
    assert_eq!(moved, 1);
    assert!(!source.exists());
    assert_eq!(fs::read(dest.join(name)).unwrap(), b"RIFF0000WAVE");
    assert_eq!(store.usage()["desk"].count, 1);
}

#[test]
fn moving_local_folders_does_not_orphan_devices_or_expose_local_files() {
    let root = tempfile::tempdir().unwrap();
    let paths = AppPaths::for_data_dir(&root.path().join("data"), AppIdentity::openwhisper());
    let mut initial = AppSettings::default();
    let host = root.path().join("host");
    initial.extra.insert(
        "remote_host_client_directories".into(),
        json!({"desk":host}),
    );
    initial.general.save_directory = root.path().join("personal").display().to_string();
    let settings = Arc::new(RwLock::new(initial.clone()));
    let store = configured_store(&paths, &settings);
    upload(&store, "laptop", "dictation", "note");
    let mut changed = initial.clone();
    changed.general.save_directory.clear();
    HostFolders::local_folder_change(&paths, &initial, &mut changed).unwrap();
    *settings.write().unwrap() = changed.clone();
    let restarted = configured_store(&paths, &settings);
    assert_eq!(restarted.usage()["laptop"].count, 1);
    let folders = HostFolders::backup_folders(&paths, &changed, true);
    assert!(
        folders
            .iter()
            .any(|(member, p)| member == "recordings/devices/laptop/note" && p.is_dir())
    );
    for invalid in [
        host.join("captures"),
        root.path().join("personal/recordings/devices/laptop"),
    ] {
        let mut next = changed.clone();
        next.general.captures_directory = invalid.display().to_string();
        assert!(HostFolders::local_folder_change(&paths, &changed, &mut next).is_err());
    }
}

#[test]
fn recovery_is_exclusive_and_durable_and_never_trusts_client_claims() {
    use ow_remote::{DeviceRegistry, records::StorageLimits};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("store");
    let store = HostRecordStore::on_disk(root.clone());
    upload(&store, "old", "dictation", "note");
    upload(&store, "other", "dictation", "separate");
    let devices = vec![computer("new"), computer("other")];
    let saved = Arc::new(RwLock::new(Vec::new()));
    let copy = saved.clone();
    let registry = DeviceRegistry::with_devices(devices).try_saved_by(move |devices| {
        *copy.write().unwrap() = devices;
        Ok(())
    });
    let list = |device: &PairedDevice| {
        store
            .handle(
                "records_list",
                &json!({
                    "kind":"dictation", "record_owner_ids":["old"], "owner_id":"old"
                }),
                &[],
                device,
            )
            .unwrap()["records"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(list(&computer("new")), 0);
    assert_eq!(list(&computer("other")), 1);
    assert!(
        store
            .recover_device_records(&registry, "other", "new")
            .is_err()
    );
    assert!(
        store
            .recover_device_records(&registry, "missing", "new")
            .is_err()
    );
    assert!(
        store
            .recover_device_records(&registry, "old", "gone")
            .is_err()
    );
    assert!(
        store
            .recover_device_records(&registry, "../old", "new")
            .is_err()
    );
    assert!(saved.read().unwrap().is_empty());
    store
        .recover_device_records(&registry, "old", "new")
        .unwrap();
    assert!(
        store
            .recover_device_records(&registry, "old", "other")
            .is_err()
    );
    assert_eq!(list(&registry.get("other").unwrap()), 1);
    let restored = DeviceRegistry::with_devices(saved.read().unwrap().clone());
    let granted = restored.get("new").unwrap();
    assert_eq!(granted.record_owner_ids, vec!["old"]);
    assert_eq!(list(&granted), 1);
    let used = store.usage()["old"].bytes;
    let limited = HostRecordStore::on_disk(root).with_limits(move || StorageLimits {
        total: 0,
        per_computer: used + 1,
    });
    let begin = json!({"kind":"dictation","record_id":"another","files":1,"bytes":2});
    let err = limited
        .handle("records_begin", &begin, &[], &granted)
        .unwrap_err();
    assert!(err.to_string().contains("storage limit"));
    assert!(registry.remove_device("new"));
    store
        .recover_device_records(&registry, "old", "other")
        .unwrap();
    let only = registry.get("other").unwrap();
    assert_eq!(list(&only), 2);
    assert_eq!(store.summary(&only)["dictation"]["count"], 2);
    let clear = json!({"kind":"dictation"});
    assert_eq!(
        store.handle("records_clear", &clear, &[], &only).unwrap()["deleted"],
        2
    );
    assert!(store.usage().is_empty());
}

#[test]
fn a_failed_save_or_a_busy_backup_never_grants_access() {
    use ow_remote::DeviceRegistry;
    let tmp = tempfile::tempdir().unwrap();
    let store = HostRecordStore::on_disk(tmp.path().to_owned());
    upload(&store, "old", "dictation", "note");
    let registry = DeviceRegistry::with_devices(vec![computer("new")])
        .try_saved_by(|_| Err(RemoteError::InvalidInput("settings unavailable".into())));
    let recover = || store.recover_device_records(&registry, "old", "new");
    let gate = store.gate();
    {
        let _backup = gate.pause(std::time::Duration::from_secs(1)).unwrap();
        assert!(matches!(recover(), Err(RemoteError::RecordsBusy(_))));
    }
    assert_eq!(recover().unwrap_err().to_string(), "settings unavailable");
    assert!(!gate.is_paused());
    let still_private = registry.get("new").unwrap();
    assert!(still_private.record_owner_ids.is_empty());
    assert_eq!(store.summary(&still_private)["dictation"]["count"], 0);
    assert_eq!(store.usage()["old"].count, 1);
}

#[test]
fn saved_aliases_cannot_borrow_an_active_pairing_or_duplicate_an_owner() {
    let mut a = computer("one");
    a.record_owner_ids = ["one", "two", "../invalid", "old", "old"]
        .map(str::to_owned)
        .into();
    let mut b = computer("two");
    b.record_owner_ids = vec!["old".into()];
    let registry = ow_remote::DeviceRegistry::with_devices(vec![a, b]);
    assert_eq!(registry.get("one").unwrap().record_owner_ids, vec!["old"]);
    assert!(registry.get("two").unwrap().record_owner_ids.is_empty());
}

#[test]
fn failed_index_updates_leave_the_previous_folder_untouched() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let env = MapEnv::new().with_var("OPENWHISPER_DATA_DIR", root.to_string_lossy());
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::current());
    let manifest = paths.recordings_dir.join("devices/desk/same/record.json");
    assert!(manifest.starts_with(root));
    let fail = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fail);
    let store = HostRecordStore::on_disk(root.join("transfer")).with_indexed_folders(
        move || HostFolders::from_settings(&paths, &Default::default()),
        move |_| {
            if flag.load(Ordering::SeqCst) {
                Err(RemoteError::InvalidInput("test failure".into()))
            } else {
                Ok(())
            }
        },
    );
    upload(&store, "desk", "dictation", "same");
    let original = fs::read(&manifest).unwrap();
    fail.store(true, Ordering::SeqCst);
    let device = computer("desk");
    let header = json!({"kind":"dictation","record_id":"same"});
    let updated = br#"{"kind":"dictation","id":"same","text":"new version"}"#;
    store
        .handle(
            "records_begin",
            &json!({"kind":"dictation","record_id":"same","files":1,"bytes":updated.len()}),
            &[],
            &device,
        )
        .unwrap();
    store
        .handle(
            "records_put",
            &json!({"kind":"dictation","record_id":"same","size":updated.len(),
          "offset":0,"sha256":ow_remote::sha256_bytes(updated),"name":"record.json"}),
            updated,
            &device,
        )
        .unwrap();
    assert!(
        store
            .handle("records_commit", &header, &[], &device)
            .is_err()
    );
    assert_eq!(fs::read(&manifest).unwrap(), original);
    assert_eq!(
        store
            .handle("records_delete", &header, &[], &device)
            .unwrap()["deleted"],
        false
    );
    assert_eq!(fs::read(&manifest).unwrap(), original);
    fail.store(false, Ordering::SeqCst);
    assert_eq!(
        store
            .handle("records_clear", &header, &[], &device)
            .unwrap()["deleted"],
        1
    );
    assert!(!manifest.exists());
}
