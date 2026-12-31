//! End-to-end scripted integration tests for `AppController` and `bootstrap` using fakes.
//!
//! ZERO live OS/GUI calls: uses `FakeAudioBackend`, `FakeSpeechBackend`, `FakeClipboard`,
//! `FakeSyntheticKeys`, `FakeFocusContext`, `MemoryCredentialStore`, `FakeHotkeyBackend`,
//! `FakeMeetingAudioPort`, `ScriptedConsentGate`, and `Database::in_memory()`.

use std::sync::Arc;
use std::time::Duration;

pub mod common;
use common::{build_harness, make_test_paths};
use ow_audio::write_wav_16k_mono_i16;
use ow_core::{BackupKind, DictationState};
use ow_db::backup::BackupOperation;
use ow_engine::Transcript;
use ow_meeting::consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, InsightsConsentRequest, MeetingConsentGate,
};
use ow_platform::autopaste::RecordedKeyAction;
use ow_platform::clipboard::ClipboardPort;
use ow_platform::focus::FocusSnapshot;
use ow_platform::single_instance::SingleInstanceOptions;
use tempfile::TempDir;

use openwhisper_app_lib::adapters::{KeyringSecretStore, OsLinkOpener};
use openwhisper_app_lib::bootstrap::{BootstrapError, BootstrapOptions, run_bootstrap};
use openwhisper_app_lib::consent::DesktopConsentGate;
use openwhisper_app_lib::controller::{
    ControllerError, RecordingEventEmitter, UiAppSettingsPatch, UiAppStyleRuleInput,
    UiCleanupRuleInput, UiDictionaryEntryInput, UiHistoryEntryPatch, UiHistoryQuery,
    UiSnippetEntryInput, UiUploadFileInput,
};
use openwhisper_app_lib::servers::ServerPortOverrides;
use ow_automation::actions::runtime::LinkOpener;
use ow_automation::hooks::webhooks::SecretStore;

#[test]
fn try_cleanup_profile_uses_unsaved_instructions_without_delivery_or_storage() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    let library = c.list_cleanup_profiles();
    let mut draft = library
        .profiles
        .iter()
        .find(|p| p.id == "email")
        .unwrap()
        .clone();
    draft.instructions = "As a haiku.".into();
    let clipboard = h.clipboard.snapshot().unwrap();
    h.llm.push_text_reply("Hello, spring.");
    assert_eq!(
        c.try_cleanup_profile("um hello", &draft).unwrap(),
        "Hello, spring."
    );
    draft.id.clear();
    draft.name.clear();
    h.llm.push_text_reply("Fresh morning.");
    assert_eq!(
        c.try_cleanup_profile("morning", &draft).unwrap(),
        "Fresh morning."
    );
    assert!(c.try_cleanup_profile("   ", &draft).is_err());
    draft.instructions.clear();
    assert!(c.try_cleanup_profile("hello", &draft).is_err());
    let calls = h.llm.recorded_requests();
    assert_eq!(calls.len(), 2);
    let prompt = serde_json::json!(calls[0].messages).to_string();
    assert!(prompt.contains("um hello") && prompt.contains("As a haiku."));
    assert!(!prompt.contains("professional email"));
    assert_eq!(c.list_cleanup_profiles().profiles, library.profiles);
    assert_eq!(c.list_cleanup_profiles().selected_id, library.selected_id);
    assert!(!c.get_settings().cleanup_enabled);
    assert!(
        c.query_history(UiHistoryQuery::default())
            .unwrap()
            .is_empty()
    );
    assert_eq!(h.clipboard.snapshot().unwrap(), clipboard);
}

#[test]
fn history_archive_and_export_do_not_stop_at_the_sidebar_limit() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.database()
        .with_conn(|conn| {
            // Tied timestamps also exercise the stable ID tie-breaker at page boundaries.
            conn.execute_batch(
                r#"WITH RECURSIVE takes(n) AS (
                    VALUES (1) UNION ALL SELECT n+1 FROM takes WHERE n < 1003
                )
                INSERT INTO transcription_history
                    (id, created_at, updated_at, raw_text, archived, metadata_json)
                SELECT printf('take-%05d', n), '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                       'hello', n = 1, CASE WHEN n = 1003 THEN '{"origin_device_id":"remote"}' END
                FROM takes;"#,
            )?;
            Ok(())
        })
        .unwrap();

    let export = |ids| {
        let json = c.export_history("json", ids).unwrap();
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let local: Vec<_> = (1..=1002).rev().map(|i| format!("take-{i:05}")).collect();
    assert_eq!(export(None), local);
    assert_eq!(
        export(Some(vec![local[1000].clone()])),
        [local[1000].clone()]
    );
    assert!(export(Some(vec![])).is_empty());

    // Rune includes the device-owned card, excludes archived text and keeps
    // annotations beyond the first two batches.
    c.annotate_history_entry("take-00002", Some("Last visible".into()), None, None)
        .unwrap();
    let archive = c.history_archive().unwrap();
    assert_eq!(archive[0].origin_device_id.as_deref(), Some("remote"));
    assert!(archive[0].reference.is_none());
    assert!(archive[1..].iter().all(|row| row.reference.is_some()));
    assert!(archive[1..].iter().map(|row| &row.id).eq(&local[..1001]));
    assert_eq!(archive[1001].annotations.as_deref(), Some("Last visible"));
}

#[test]
fn dictation_pipeline_end_to_end_cleanup_paste_history_stats_and_delete_forgets_events() {
    let harness = build_harness(vec![]);

    // 1. Seed personal dictionary & voice snippet via CRUD methods.
    let dict = harness
        .controller
        .upsert_dictionary_entry(UiDictionaryEntryInput {
            id: None,
            phrase: "open whisper".to_owned(),
            replacement: "OpenWhisper".to_owned(),
            case_sensitive: false,
            notes: Some("Product spelling".to_owned()),
        })
        .expect("insert dictionary term");
    assert_eq!(dict.replacement, "OpenWhisper");

    let snippet = harness
        .controller
        .upsert_snippet_entry(UiSnippetEntryInput {
            allow_clipboard: false,
            formatted: false,
            id: None,
            trigger: "my link".to_owned(),
            expansion: "https://openwhisper.app".to_owned(),
            category: "Links".to_owned(),
            enabled: true,
        })
        .expect("insert snippet");
    assert_eq!(snippet.category, "Links");

    // 2. Script speech engine output containing both the dictionary phrase and snippet trigger.
    harness.speech.push_response(Ok(Transcript {
        text: "open whisper supports my link".to_owned(),
        words: vec![],
        segments: vec![],
        audio_processed_s: 0.4,
    }));

    // Seed pre-existing clipboard text so restore_clipboard can be verified if enabled.
    harness
        .clipboard
        .write_text("prior clipboard")
        .expect("seed clipboard");

    // 3. Start dictation -> Recording.
    let started = harness
        .controller
        .start_dictation()
        .expect("start dictation");
    assert_eq!(started, DictationState::Recording);
    assert_eq!(
        harness.controller.get_dictation_state(),
        DictationState::Recording
    );

    // Allow the fake audio thread to push audible frames.
    std::thread::sleep(Duration::from_millis(60));

    // 4. Stop dictation -> transcribe -> dictionary/snippet cleanup -> auto-paste -> history + stats.
    let stopped = harness.controller.stop_dictation().expect("stop dictation");
    assert_eq!(stopped.state, DictationState::Idle);
    let entry = stopped.entry.expect("dictation produced history entry");

    assert_eq!(entry.raw_text, "open whisper supports my link");
    assert_eq!(entry.text, "OpenWhisper supports https://openwhisper.app");
    assert!(entry.cleaned_up);

    // Auto-paste drove synthetic Ctrl+V and delivered cleaned text to the clipboard.
    assert!(
        harness.keys.actions().contains(&RecordedKeyAction::Paste),
        "expected synthetic paste chord, got {:?}",
        harness.keys.actions()
    );
    assert_eq!(
        harness
            .clipboard
            .read_text()
            .expect("read clipboard")
            .as_deref(),
        Some("OpenWhisper supports https://openwhisper.app")
    );

    // Copy-last-raw puts the raw uncleaned transcript on the clipboard.
    let copied_raw = harness
        .controller
        .copy_last_raw_dictation()
        .expect("copy last raw");
    assert_eq!(copied_raw.as_deref(), Some("open whisper supports my link"));
    assert_eq!(
        harness
            .clipboard
            .read_text()
            .expect("read raw clipboard")
            .as_deref(),
        Some("open whisper supports my link")
    );

    // 5. History search, retitle, update, annotate, export.
    let found = harness
        .controller
        .query_history(UiHistoryQuery {
            search: Some("OpenWhisper".to_owned()),
            ..UiHistoryQuery::default()
        })
        .expect("query history");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, entry.id);
    let saved_details = found[0].details.as_ref().expect("saved recording details");
    let live = entry.dictation_stats.as_ref().expect("live timing");
    assert_eq!(saved_details.transcription_ms, Some(live.transcription_ms));
    assert_eq!(saved_details.file_size_bytes, live.file_size_bytes);
    assert!(saved_details.file_size_bytes.is_some_and(|size| size > 0));
    assert!(
        saved_details.cleanup_model.is_none(),
        "local personalization has no AI provider"
    );
    assert!(
        found[0].dictation_stats.is_none(),
        "host timings stay transient"
    );

    let retitled = harness
        .controller
        .retitle_history_entry(&entry.id, "Launch Check")
        .expect("retitle")
        .expect("entry exists");
    assert_eq!(retitled.title, "Launch Check");

    let updated = harness
        .controller
        .update_history_entry(
            &entry.id,
            UiHistoryEntryPatch {
                version: None,
                starred: Some(true),
                tags: Some(vec!["verified".to_owned()]),
                title: None,
                annotations: None,
            },
        )
        .expect("update history")
        .expect("updated exists");
    assert!(updated.starred);
    assert_eq!(updated.tags, vec!["verified".to_owned()]);

    let exported_md = harness
        .controller
        .export_history("markdown", Some(vec![entry.id.clone()]))
        .expect("export markdown");
    assert!(exported_md.contains("OpenWhisper supports https://openwhisper.app"));
    let exported_json = harness
        .controller
        .export_history("json", Some(vec![entry.id.clone()]))
        .expect("export json");
    let export: serde_json::Value = serde_json::from_str(&exported_json).unwrap();
    let row = &export["entries"][0];
    assert_eq!(row["rawText"], entry.raw_text);
    assert_eq!(row["cleanedText"], entry.text);
    assert_eq!(row["showOriginal"], false);
    let metadata: serde_json::Value =
        serde_json::from_str(row["metadataJson"].as_str().unwrap()).unwrap();
    assert_eq!(metadata["file_size"], live.file_size_bytes.unwrap());
    assert!(metadata["transcription_time_s"].is_number());

    // 6. Explicit StatsRepository::record was invoked.
    let stats = harness
        .controller
        .get_stats_summary()
        .expect("stats summary");
    assert_eq!(stats.total_dictations, 1);
    assert!(stats.total_words >= 4);

    // 7. EventBus contains the replayable transcription.completed event for this entry...
    let (replay_before, _gap) = harness.controller.event_bus().since(0, None);
    assert!(
        replay_before
            .iter()
            .any(|ev| ev.matches_entry_id(&entry.id)),
        "expected replayable event for entry {}",
        entry.id
    );

    // ...and deleting the history entry forgets its replayable events!
    let deleted = harness
        .controller
        .delete_history_entry(&entry.id)
        .expect("delete history entry");
    assert!(deleted);
    assert!(
        harness
            .controller
            .get_history_entry(&entry.id)
            .expect("get after delete")
            .is_none()
    );
    let (replay_after, _gap) = harness.controller.event_bus().since(0, None);
    assert!(
        !replay_after.iter().any(|ev| ev.matches_entry_id(&entry.id)),
        "deleted history entry must be purged from EventBus replay buffer"
    );

    // UI event emitter observed dictation state transitions, overlay state, audio levels, and history addition.
    let emitted = harness.emitter.events();
    assert!(
        emitted
            .iter()
            .any(|(name, payload)| name == "dictation:state" && payload.get("state").is_some())
    );
    let stages: Vec<&str> = emitted
        .iter()
        .filter(|(name, _)| name == "overlay:state")
        .map(|(_, payload)| {
            payload["processingStage"]
                .as_str()
                .unwrap_or_else(|| payload["state"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        stages,
        ["Recording", "processing", "transcribing", "Hidden"],
        "Plain dictation should not announce AI cleanup or go back to Processing on paste"
    );
    assert!(
        !emitted.iter().any(|(name, payload)| name == "overlay:state"
            && matches!(
                payload.get("state").and_then(|v| v.as_str()),
                Some("Idle" | "Transcribing" | "Pasting")
            )),
        "overlay:state must emit OverlayState variants (Hidden/Processing), never Idle/Transcribing/Pasting"
    );
    assert!(
        emitted
            .iter()
            .any(|(name, payload)| name == "audio:level" && payload.get("db").is_some())
    );
    assert!(
        emitted
            .iter()
            .any(|(name, _)| name == "openwhisper://history-added")
    );
}

#[test]
fn dictation_cancel_resets_state_and_records_no_history() {
    let harness = build_harness(vec![]);

    assert_eq!(
        harness.controller.start_dictation().expect("start"),
        DictationState::Recording
    );
    let canceled = harness.controller.cancel_dictation().expect("cancel");
    assert_eq!(canceled, DictationState::Idle);
    assert_eq!(
        harness.controller.get_dictation_state(),
        DictationState::Idle
    );

    let history = harness
        .controller
        .query_history(UiHistoryQuery::default())
        .expect("query empty history");
    assert!(history.is_empty());
}

#[tokio::test]
async fn per_meeting_consent_is_enforced_fresh_on_every_meeting() {
    let harness = build_harness(vec![
        ConsentDecision::Approved,
        ConsentDecision::declined("Declined for second meeting"),
    ]);

    // Meeting 1 requests AI insights -> gate approves -> cloud_enabled = true.
    let m1 = harness
        .controller
        .start_meeting("Architecture Sync".to_owned(), true)
        .await
        .expect("start meeting 1");
    assert!(m1.has_insights);
    assert_eq!(harness.consent_gate.insights_requests().len(), 1);
    let ended_m1 = harness
        .controller
        .stop_meeting(&m1.id)
        .await
        .expect("stop meeting 1")
        .expect("m1 detail");
    assert_eq!(ended_m1.status, "completed");

    // Meeting 2 requests AI insights -> gate is asked AGAIN (no persisted grant!) and declines.
    let m2 = harness
        .controller
        .start_meeting("Private 1:1".to_owned(), true)
        .await
        .expect("start meeting 2");
    assert!(
        !m2.has_insights,
        "declined consent must run transcript-only without reusing prior approval"
    );
    assert_eq!(harness.consent_gate.insights_requests().len(), 2);
    let _ = harness
        .controller
        .stop_meeting(&m2.id)
        .await
        .expect("stop meeting 2");

    // Meeting 3 runs transcript-only (with_insights = false) -> consent gate is NOT prompted.
    let m3 = harness
        .controller
        .start_meeting("Local Notes Only".to_owned(), false)
        .await
        .expect("start meeting 3");
    assert!(!m3.has_insights);
    assert_eq!(harness.consent_gate.insights_requests().len(), 2);
    let _ = harness
        .controller
        .stop_meeting(&m3.id)
        .await
        .expect("stop meeting 3");

    let list = harness.controller.list_meetings().expect("list meetings");
    assert_eq!(list.len(), 3);
}

#[test]
fn cleanup_prompt_overrides_the_saved_preset_and_hf_policy_survives_restart() {
    let h = common::make_harness(vec![], true);
    let controller = &h.controller;
    let saved = controller
        .update_settings(UiAppSettingsPatch {
            cleanup_level: Some("high".into()),
            hf_access_policy: Some("offline".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(saved.cleanup_level, "high");
    let custom = controller
        .update_settings(UiAppSettingsPatch {
            cleanup_custom_prompt: Some("  Preserve my spelling.  ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(custom.cleanup_level, "custom");
    assert_eq!(custom.cleanup_preset, "high");
    let file = controller.paths().settings_file();
    let stored = std::fs::read_to_string(&file).unwrap();
    let value: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(value["hf_access_policy"], "never");
    assert_eq!(value["transcript_cleanup_level"], "high");
    assert_eq!(value["transcript_cleanup_prompt"], "Preserve my spelling.");
    assert!(value.get("ui_cleanup_custom").is_none());
    let settings = ow_core::AppSettings::from_json_str(&stored).unwrap();
    drop(h.controller);
    let restarted = common::with_initial_settings(h._temp, vec![], true, h.audio, None, settings);
    let controller = &restarted.controller;
    assert_eq!(controller.get_settings().hf_access_policy, "offline");
    assert_eq!(controller.get_settings().cleanup_level, "custom");
    let preset = controller
        .update_settings(UiAppSettingsPatch {
            cleanup_level: Some("light".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(preset.cleanup_level, "light");
    assert!(preset.cleanup_custom_prompt.is_empty());
    let copy = controller
        .update_settings(UiAppSettingsPatch {
            cleanup_custom_prompt: Some(ow_ai::text::prompts::PRESET_MEDIUM_PROMPT.into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(copy.cleanup_level, "light");
    assert!(copy.cleanup_custom_prompt.is_empty());
}

#[test]
fn manual_backup_chooser_cancels_safely_and_writes_only_the_selected_archive() {
    use openwhisper_app_lib::adapters::FakeFilePicker;
    let h = common::build_harness(vec![]);
    let picker = Arc::new(FakeFilePicker::default());
    let controller = h.controller.with_file_picker(picker.clone());
    let folder = TempDir::new().unwrap();
    assert!(controller.save_backup_archive(true).unwrap().is_none());
    assert!(controller.backup_status().unwrap().last_backup.is_none());
    assert_eq!(
        std::fs::read_dir(&controller.paths().backups_dir)
            .unwrap()
            .count(),
        0
    );
    let base = folder.path().join("my notes & letters");
    let archive = base.with_extension("owbackup");
    picker.set_paths(vec![base.clone()]);
    let info = controller.save_backup_archive(false).unwrap().unwrap();
    assert_eq!(info.file_name, "my notes & letters.owbackup");
    assert!(
        !controller
            .inspect_backup(&archive)
            .unwrap()
            .include_recordings
    );

    // Appending a suffix must not replace another file without confirmation.
    let saved = std::fs::read(&archive).unwrap();
    assert!(controller.save_backup_archive(true).is_err());
    picker.set_paths(vec![base.with_extension("txt")]);
    assert!(controller.save_backup_archive(true).is_err());
    picker.set_paths(vec![
        controller.paths().recordings_dir.join("nested.owbackup"),
    ]);
    assert!(controller.save_backup_archive(true).is_err());
    assert_eq!(std::fs::read(&archive).unwrap(), saved);
    picker.set_paths(vec![archive.clone()]);
    controller.save_backup_archive(true).unwrap().unwrap();
    assert!(
        controller
            .inspect_backup(&archive)
            .unwrap()
            .include_recordings
    );
    picker.set_paths(Vec::new());
    assert!(controller.save_backup_archive(false).unwrap().is_none());
    assert_eq!(
        controller
            .backup_status()
            .unwrap()
            .last_backup
            .unwrap()
            .file_name,
        info.file_name
    );
}

#[test]
fn backup_preferences_survive_restart_and_automatic_archives_wait_for_idle() {
    use chrono::{Duration, Utc};
    use ow_db::{BackupFrequency, GateActivity};
    let h = common::make_harness(vec![], true);
    let dest = tempfile::tempdir().unwrap();
    let root = &h.controller.paths().data_dir;
    let now = Utc::now();
    assert_eq!(
        h.controller.backup_status().unwrap().frequency,
        BackupFrequency::Off
    );
    h.controller
        .set_backup_schedule(BackupFrequency::Daily, 1, dest.path().into())
        .unwrap();
    assert!(
        h.controller
            .set_backup_schedule(
                BackupFrequency::Weekly,
                8,
                h.controller.paths().recordings_dir.clone()
            )
            .is_err()
    );
    assert!(
        h.controller
            .set_backup_schedule(BackupFrequency::Weekly, 0, dest.path().into())
            .is_err()
    );
    let activity = h
        .controller
        .backup_gate()
        .try_acquire_activity(GateActivity::Dictation)
        .unwrap();
    assert!(h.controller.run_scheduled_backup(now).unwrap().is_none());
    drop(activity);
    let first = h.controller.run_scheduled_backup(now).unwrap().unwrap();
    assert!(first.include_recordings && first.path.is_file());
    let manual = h
        .controller
        .create_backup(Some(dest.path().join("manual.owbackup")), false)
        .unwrap();
    assert!(root.join(ow_db::PREFERENCES_FILE).is_file());
    drop(h.controller);
    let restarted = common::with_test_profile(h._temp, vec![], true, h.audio, None);
    let controller = restarted.controller;
    let settings = controller.backup_status().unwrap();
    assert_eq!(settings.frequency, BackupFrequency::Daily);
    assert_eq!(settings.retention_count, 1);
    assert_eq!(
        settings.destination.canonicalize().unwrap(),
        dest.path().canonicalize().unwrap()
    );
    assert_eq!(settings.last_backup.unwrap().file_name, "manual.owbackup");
    assert!(
        controller
            .run_scheduled_backup(now + Duration::hours(23))
            .unwrap()
            .is_none()
    );
    let second = controller
        .run_scheduled_backup(now + Duration::hours(25))
        .unwrap()
        .unwrap();
    assert!(second.path.is_file() && !first.path.exists() && manual.path.is_file());
    controller
        .set_backup_schedule(BackupFrequency::Off, 1, dest.path().into())
        .unwrap();
    assert!(
        controller
            .run_scheduled_backup(now + Duration::days(3))
            .unwrap()
            .is_none()
    );
}

#[test]
fn python_backup_preferences_show_the_latest_archive_and_weekly_schedule() {
    let h = common::build_harness(vec![]);
    let dest = tempfile::tempdir().unwrap();
    let stamp = chrono::Utc::now();
    let prefs = serde_json::json!({
        "frequency":"weekly", "retention_count":8, "destination": dest.path(),
        "last_auto_at":stamp.timestamp(), "scheduled_archives":[],
        "last_backup":{"path":dest.path().join("previous.owbackup"), "created_at":stamp.to_rfc3339(),
            "app_version":"1.2.3", "schema_version":23, "include_recordings": true,
            "file_count":42,"total_bytes":999,"archive_bytes":777,"warnings":[]}
    });
    std::fs::write(
        h.controller.paths().data_dir.join(ow_db::PREFERENCES_FILE),
        prefs.to_string(),
    )
    .unwrap();
    drop(h.controller);
    let controller = common::with_test_profile(h._temp, vec![], true, h.audio, None);
    let status = controller.controller.backup_status().unwrap();
    assert_eq!(status.frequency, ow_db::BackupFrequency::Weekly);
    assert_eq!(status.retention_count, 8);
    assert_eq!(status.last_backup.unwrap().size_bytes, 777);
    assert_eq!(status.next_backup_at, Some(stamp.timestamp() + 7 * 86400));
}

#[test]
fn backup_create_inspect_and_lock_gate_coordination() {
    let harness = build_harness(vec![]);

    // Persist a setting change so settings JSON exists in data_dir.
    let updated = harness
        .controller
        .update_settings(UiAppSettingsPatch {
            font_scale: Some(115),
            theme_mode: Some("light".to_owned()),
            ..UiAppSettingsPatch::default()
        })
        .expect("update settings");
    assert_eq!(updated.font_scale, 115);
    assert_eq!(updated.theme_mode, "light");

    // Create and inspect a verified .owbackup archive.
    let backup_path = harness.controller.paths().backups_dir.join("test.owbackup");
    let created = harness
        .controller
        .create_backup(Some(backup_path.clone()), true)
        .expect("create backup");
    assert_eq!(created.kind, BackupKind::OpenWhisper);
    assert!(backup_path.is_file());

    let inspected = harness
        .controller
        .inspect_backup(&backup_path)
        .expect("inspect backup");
    assert_eq!(inspected.kind, BackupKind::OpenWhisper);
    assert_eq!(inspected.format, "openwhisper-backup");
    assert!(!inspected.members.is_empty());

    // While a backup lock is held, dictation start is refused as Busy (`a17-backup-transfer`).
    let _backup_guard = harness
        .controller
        .backup_gate()
        .try_acquire_backup(BackupOperation::Backup)
        .expect("acquire backup lock");
    let err = harness
        .controller
        .start_dictation()
        .expect_err("dictation must be refused during active backup");
    assert!(matches!(
        err,
        ControllerError::Backup(_) | ControllerError::Busy(_)
    ));
}

#[test]
fn personalize_walkthrough_export_and_upload_queue_work() {
    let harness = build_harness(vec![]);

    // App styles and cleanup rules CRUD
    let style = harness
        .controller
        .upsert_app_style(UiAppStyleRuleInput {
            id: None,
            app_name: "VS Code".to_owned(),
            category: "code".to_owned(),
            tone: "technical".to_owned(),
            custom_instruction: "Preserve snake_case identifiers.".to_owned(),
            enabled: true,
        })
        .expect("upsert app style");
    assert_eq!(style.category, "code");
    assert_eq!(style.tone, "technical");
    assert_eq!(
        harness
            .controller
            .list_app_styles()
            .expect("list styles")
            .len(),
        1
    );
    assert!(
        harness
            .controller
            .delete_app_style(&style.id)
            .expect("delete style")
    );

    let rule = harness
        .controller
        .upsert_cleanup_rule(UiCleanupRuleInput {
            id: None,
            name: "Strip fillers".to_owned(),
            instruction: "Remove um and uh.".to_owned(),
            source: "user".to_owned(),
            enabled: true,
        })
        .expect("upsert cleanup rule");
    assert_eq!(rule.source, "user");
    assert_eq!(
        harness
            .controller
            .list_cleanup_rules()
            .expect("list rules")
            .len(),
        1
    );
    assert!(
        harness
            .controller
            .delete_cleanup_rule(&rule.id)
            .expect("delete rule")
    );

    // Walkthrough lifecycle + PDF, DOCX, Markdown export
    let wt = harness
        .controller
        .start_walkthrough("Setup Parakeet".to_owned())
        .expect("start walkthrough");
    assert_eq!(wt.status, "capturing");
    harness
        .controller
        .capture_walkthrough_shot(&wt.id, None)
        .unwrap();
    let stopped_wt = harness
        .controller
        .stop_walkthrough(&wt.id)
        .expect("stop walkthrough")
        .expect("walkthrough present");
    assert_eq!(stopped_wt.status, "ready");

    let pdf_out = harness
        .controller
        .export_walkthrough(&wt.id, "pdf", None)
        .expect("export pdf");
    let pdf_bytes = std::fs::read(&pdf_out.output_path).expect("read pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-"));

    let docx_out = harness
        .controller
        .export_walkthrough(&wt.id, "docx", None)
        .expect("export docx");
    let docx_bytes = std::fs::read(&docx_out.output_path).expect("read docx");
    assert!(docx_bytes.starts_with(b"PK"));

    let md_out = harness
        .controller
        .export_walkthrough(&wt.id, "markdown", None)
        .expect("export md");
    let md_text = std::fs::read_to_string(&md_out.output_path).expect("read md");
    assert!(md_text.contains("Setup Parakeet"));

    // Upload queue enqueue/list/remove
    let queued = harness
        .controller
        .enqueue_upload_files(
            vec![UiUploadFileInput {
                request_id: None,
                file_name: "clip.wav".to_owned(),
                file_size_bytes: 360_000,
                file_path: None,
            }],
            "parakeet-tdt-0.6b-v2".to_owned(),
        )
        .expect("enqueue upload");
    assert_eq!(queued.len(), 1);
    assert_eq!(harness.controller.list_upload_jobs().len(), 1);
    assert!(harness.controller.remove_upload_job(&queued[0].id));
    assert!(harness.controller.list_upload_jobs().is_empty());
}

#[test]
fn bounded_shutdown_cancels_tokens_closes_db_and_is_idempotent() {
    let harness = build_harness(vec![]);
    let root_cancel = harness.controller.root_cancel_token();
    assert!(!root_cancel.is_canceled());

    // Start a dictation so shutdown must cancel active capture cleanly.
    let _ = harness
        .controller
        .start_dictation()
        .expect("start dictation");

    let report = harness.controller.shutdown();
    assert!(report.aborted_error.is_none());
    assert!(root_cancel.is_canceled());
    assert!(harness.controller.is_shutting_down());

    // Verify step ordering: root cancellation happens before database close.
    let cancel_pos = report
        .executed
        .iter()
        .position(|n| n == "cancel_root_tokens")
        .expect("cancel_root_tokens executed");
    let db_close_pos = report
        .executed
        .iter()
        .position(|n| n == "close_database")
        .expect("close_database executed");
    assert!(cancel_pos < db_close_pos);

    assert!(!harness.controller.get_diagnostics().database_open);

    // Calling shutdown a second time is a safe idempotent no-op.
    let second = harness.controller.shutdown();
    assert!(second.executed.is_empty());

    // New dictation starts are refused once shutting down.
    let err = harness
        .controller
        .start_dictation()
        .expect_err("dictation refused after shutdown");
    assert!(matches!(err, ControllerError::Busy(_)));
}

#[test]
fn bootstrap_enforces_single_instance_guard_and_opens_db() {
    let temp = TempDir::new().expect("temp dir");
    let data_dir = temp.path().join("data");
    let lock_dir = temp.path().join("locks");
    let paths = make_test_paths(&data_dir);

    let opts = BootstrapOptions {
        paths_override: Some(paths.clone()),
        acquire_single_instance: true,
        single_instance_options: SingleInstanceOptions {
            lock_dir: Some(lock_dir.clone()),
            account_override: Some("test-user".to_owned()),
            ..SingleInstanceOptions::default()
        },
        install_dir: Some(temp.path().join("install")),
        in_memory_db: false,
    };

    let ctx1 = run_bootstrap(opts.clone()).expect("first bootstrap succeeds");
    assert!(ctx1.database.is_open());

    // Second launch against the same data dir and account must fail with AlreadyRunning.
    let err = match run_bootstrap(opts.clone()) {
        Ok(_) => panic!("second instance should be rejected"),
        Err(err) => err,
    };
    assert!(matches!(err, BootstrapError::AlreadyRunning(_)));

    // Dropping the first context releases the lock so a new launch succeeds.
    drop(ctx1);
    let ctx2 = run_bootstrap(opts).expect("bootstrap succeeds after first instance exits");
    assert!(ctx2.database.is_open());
}

#[test]
fn scratchpad_walkthrough_update_and_backup_restore_stage_work() {
    let harness = build_harness(vec![]);

    // 1. save_scratchpad_entry persists to History + records stats.
    let saved = harness
        .controller
        .save_scratchpad_entry(
            "Sprint Notes".to_owned(),
            "Ship Tauri v2 shell with full IPC parity.".to_owned(),
        )
        .expect("save scratchpad");
    assert_eq!(saved.title, "Sprint Notes");
    assert!(saved.tags.contains(&"scratchpad".to_owned()));
    assert_eq!(
        harness
            .controller
            .get_stats_summary()
            .expect("stats")
            .total_dictations,
        1
    );

    // 2. update_walkthrough patches title and markdown cleanly.
    let wt = harness
        .controller
        .start_walkthrough("Draft Guide".to_owned())
        .expect("start walkthrough");
    let patched = harness
        .controller
        .update_walkthrough(
            &wt.id,
            serde_json::json!({
                "title": "Final Guide",
                "writeupMarkdown": "# Final Guide\n\nUpdated body."
            }),
        )
        .expect("update walkthrough")
        .expect("walkthrough exists");
    assert_eq!(patched.title, "Final Guide");
    assert!(patched.writeup_markdown.contains("Updated body."));
    let _ = harness
        .controller
        .stop_walkthrough(&wt.id)
        .expect("stop walkthrough before backup");

    // 3. stage_backup_restore stages a created archive cleanly.
    let archive = harness
        .controller
        .paths()
        .backups_dir
        .join("restore-test.owbackup");
    let _ = harness
        .controller
        .create_backup(Some(archive.clone()), false)
        .expect("create backup");
    let staged = harness
        .controller
        .stage_backup_restore(&archive)
        .expect("stage_backup_restore");
    assert!(staged.staged);
    assert!(staged.message.contains("Restart RustyWhisper"));
}

// ---------------------------------------------------------------------------
// Phase 7 Production Runtime Integration Tests (100% Headless with Fakes)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ephemeral_desktop_consent_gate_approve_deny_timeout_and_shutdown() {
    let emitter = Arc::new(RecordingEventEmitter::new());
    let gate = Arc::new(DesktopConsentGate::with_timeout(
        emitter.clone(),
        Duration::from_millis(120),
    ));

    let make_req = |meeting_id: &str| InsightsConsentRequest {
        meeting_id: meeting_id.to_owned(),
        meeting_title: format!("Meeting {meeting_id}"),
        purpose: ConsentPurpose::StartLiveInsights,
        destination: ConsentDestination::builtin_llm("openai", "OpenAI (gpt-4o)", "gpt-4o", true),
        from_dashboard: false,
    };

    // 1. Approve flow
    let gate_approve = Arc::clone(&gate);
    let emitter_approve = Arc::clone(&emitter);
    let req1 = make_req("m-1");
    let responder = tokio::spawn(async move {
        for _ in 0..30 {
            if let Some((_, payload)) = emitter_approve
                .events()
                .into_iter()
                .rev()
                .find(|(name, _)| name == "consent:request")
                && let Some(req_id) = payload.get("requestId").and_then(|v| v.as_str())
            {
                assert!(gate_approve.respond(req_id, true));
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("expected consent:request event");
    });
    let dec1 = gate.request_insights_consent(&req1).await;
    responder.await.expect("responder task");
    assert_eq!(dec1, ConsentDecision::Approved);

    // 2. Deny flow (confirming approval was NEVER persisted across meetings!)
    let prev_count = emitter
        .events()
        .iter()
        .filter(|(n, _)| n == "consent:request")
        .count();
    let gate_deny = Arc::clone(&gate);
    let emitter_deny = Arc::clone(&emitter);
    let req2 = make_req("m-2");
    let responder2 = tokio::spawn(async move {
        for _ in 0..30 {
            let consent_events: Vec<_> = emitter_deny
                .events()
                .into_iter()
                .filter(|(name, _)| name == "consent:request")
                .collect();
            if consent_events.len() > prev_count
                && let Some(req_id) = consent_events
                    .last()
                    .and_then(|(_, p)| p.get("requestId"))
                    .and_then(|v| v.as_str())
            {
                assert!(gate_deny.respond(req_id, false));
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("expected second consent:request event");
    });
    let dec2 = gate.request_insights_consent(&req2).await;
    responder2.await.expect("responder2 task");
    assert!(!dec2.is_approved());

    // 3. Timeout flow (no response -> declined, cleaned up from pending map)
    let dec3 = gate.request_insights_consent(&make_req("m-3")).await;
    assert!(!dec3.is_approved());
    assert_eq!(gate.pending_count(), 0);

    // 4. Shutdown cancellation wakes pending prompt immediately
    let long_gate = Arc::new(DesktopConsentGate::with_timeout(
        emitter.clone(),
        Duration::from_secs(30),
    ));
    let mut backup = make_req("backup");
    backup.purpose = ConsentPurpose::BackupAgentFailover;
    backup.destination = ConsentDestination::installed_agent("codex", "Codex", "test-model");
    {
        let request = long_gate.request_insights_consent(&backup);
        tokio::pin!(request);
        tokio::select! {
            _=&mut request=>panic!("approval should wait"),
            _=tokio::time::sleep(Duration::from_millis(10))=>{}
        }
        assert_eq!(long_gate.pending_count(), 1);
    }
    let events = emitter.events();
    let prompt = &events[events.len() - 2].1;
    assert_eq!(prompt["kind"], "meeting_backup");
    assert_eq!(prompt["destination"], "Codex (test-model)");
    assert_eq!(events.last().unwrap().0, "consent:closed");
    assert_eq!(events.last().unwrap().1["requestId"], prompt["requestId"]);
    assert_eq!(long_gate.pending_count(), 0);
    assert!(!long_gate.respond(prompt["requestId"].as_str().unwrap(), true));

    let long_gate_cancel = Arc::clone(&long_gate);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        long_gate_cancel.cancel_all();
    });
    let dec4 = long_gate.request_insights_consent(&make_req("m-4")).await;
    assert!(!dec4.is_approved());
    assert_eq!(long_gate.pending_count(), 0);
}

#[test]
fn wav_audio_player_play_pause_seek_stop_and_events_via_fake_backend() {
    let harness = build_harness(vec![]);

    // Synthesize a valid 1-second 16 kHz mono WAV file inside the temp recordings dir.
    let wav_path = harness.controller.paths().recordings_dir.join("sample.wav");
    let samples: Vec<i16> = (0..16_000)
        .map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16)
        .collect();
    write_wav_16k_mono_i16(&wav_path, &samples).expect("write test wav");

    let path_str = wav_path.display().to_string();

    // Play
    let play_res = harness
        .controller
        .audio_playback_play(&path_str, 0)
        .expect("play wav");
    assert!(play_res.playing);
    assert!(play_res.duration_ms >= 900);
    assert_eq!(play_res.position_ms, 0);

    // Seek
    let seek_res = harness
        .controller
        .audio_playback_seek(450)
        .expect("seek wav");
    assert_eq!(seek_res.position_ms, 450);

    // Pause
    let pause_res = harness.controller.audio_playback_pause();
    assert!(!pause_res.playing);
    assert_eq!(pause_res.position_ms, 450);

    // State snapshot
    let st = harness.controller.audio_playback_state();
    assert!(!st.playing);
    assert_eq!(st.position_ms, 450);
    assert!(st.path.is_some());

    // Stop
    let stop_res = harness.controller.audio_playback_stop();
    assert!(stop_res.stopped);
    let stopped_state = harness.controller.audio_playback_state();
    assert!(!stopped_state.playing);
    assert!(stopped_state.path.is_none());

    // audio:playback events were emitted
    let playback_events: Vec<_> = harness
        .emitter
        .events()
        .into_iter()
        .filter(|(name, _)| name == "audio:playback")
        .collect();
    assert!(playback_events.len() >= 4);
}

#[tokio::test]
async fn credential_store_api_key_lifecycle_and_never_persisted_in_settings() {
    let harness = common::make_harness(vec![], true);

    // Initially unconfigured (or env-only if runner env has keys; check our test provider "typesafe").
    let set_res = harness
        .controller
        .set_api_key("typesafe", "sk-test-secret-key-12345")
        .expect("set api key");
    assert!(set_res.ok);

    let statuses = harness.controller.list_api_key_status();
    let ts_status = statuses
        .iter()
        .find(|s| s.provider == "typesafe")
        .expect("typesafe status present");
    assert!(ts_status.configured);
    assert_eq!(ts_status.source, "keyring");

    // Verify API key against MockLlmClient
    let verify_res = harness.controller.verify_api_key("typesafe", None).await;
    assert!(verify_res.valid);

    // Trigger a settings save and confirm the raw secret NEVER appears in openwhisper_settings.json!
    let _ = harness
        .controller
        .update_settings(UiAppSettingsPatch {
            cleanup_provider: Some("typesafe".to_owned()),
            ..UiAppSettingsPatch::default()
        })
        .expect("save settings");
    let raw_settings =
        std::fs::read_to_string(harness.controller.paths().settings_file()).expect("read settings");
    assert!(
        !raw_settings.contains("sk-test-secret-key-12345"),
        "API key must NEVER be persisted to openwhisper_settings.json"
    );

    // Delete key
    let del_res = harness
        .controller
        .delete_api_key("typesafe")
        .expect("delete api key");
    assert!(del_res.ok);
    let after = harness.controller.list_api_key_status();
    let ts_after = after
        .iter()
        .find(|s| s.provider == "typesafe")
        .expect("typesafe status after delete");
    assert!(!ts_after.configured);
    assert_eq!(ts_after.source, "none");

    // KeyringSecretStore adapter round-trip & OsLinkOpener URL validation
    let secret_store = KeyringSecretStore::new(Arc::clone(harness.controller.credential_store()));
    secret_store
        .set_secret("wh_test", "top-secret-hmac")
        .expect("set webhook secret");
    assert_eq!(
        secret_store
            .get_secret("wh_test")
            .expect("get webhook secret")
            .as_deref(),
        Some("top-secret-hmac")
    );
    secret_store
        .delete_secret("wh_test")
        .expect("delete webhook secret");
    assert!(
        secret_store
            .get_secret("wh_test")
            .expect("get deleted secret")
            .is_none()
    );

    assert!(OsLinkOpener::validate_http_url("https://openwhisper.app/docs").is_ok());
    assert!(OsLinkOpener::validate_http_url("http://127.0.0.1:8766").is_ok());
    assert!(OsLinkOpener::validate_http_url("file:///C:/Windows/System32/calc.exe").is_err());
    assert!(OsLinkOpener::validate_http_url("javascript:alert(1)").is_err());
    let opener = OsLinkOpener;
    assert!(opener.open_url("file:///etc/passwd").is_err());
}

#[test]
fn component_listing_hf_consent_and_gpu_crash_offer_dismiss_flow() {
    let harness = build_harness(vec![]);

    // 1. Component listing includes runtimes and speech models.
    let components = harness.controller.list_components();
    assert!(components.iter().any(|c| c.kind == "runtime"));
    assert!(components.iter().any(|c| c.kind == "model"));

    // 2. HF consent enforcement: default policy is Ask, so hf_consent_accepted=false returns consent_required.
    let dl_refused = harness.controller.download_component("parakeet-v3", false);
    assert!(!dl_refused.started);
    assert_eq!(dl_refused.status, "consent_required");

    // 3. GPU crash offer detection + one-time .offered marker (`a03-cpu-runtime-offer-after-crash`).
    let crash_log = harness.controller.paths().log_dir.join("crash.log");
    std::fs::write(
        &crash_log,
        "time: 2026-12-14T09:50:00Z\nmodule: ggml-cuda.dll (nemo_speech_asr_c)\n",
    )
    .expect("write crash.log");

    let detected = harness
        .controller
        .check_gpu_crash_offer()
        .expect("crash offer should be detected");
    assert!(detected.crash_module.contains("ggml-cuda"));
    assert!(
        harness
            .emitter
            .events()
            .iter()
            .any(|(name, _)| name == "gpu:crash_offer")
    );

    // Dismissing with switch_to_cpu = false writes .offered marker so the same crash is NOT re-offered.
    let dismissed = harness
        .controller
        .dismiss_gpu_crash_offer(false)
        .expect("dismiss offer");
    assert!(!dismissed.switched);
    assert!(
        harness.controller.check_gpu_crash_offer().is_none(),
        "already-offered crash must not be re-offered"
    );

    // A newer crash log triggers a fresh offer, and switch_to_cpu = true switches computeDevice to cpu.
    std::fs::write(
        &crash_log,
        "time: 2026-12-14T09:59:00Z\nmodule: ggml-cuda.dll\n",
    )
    .expect("write newer crash.log");
    assert!(harness.controller.check_gpu_crash_offer().is_some());
    let switched = harness
        .controller
        .dismiss_gpu_crash_offer(true)
        .expect("accept cpu switch");
    assert!(switched.switched);
    assert_eq!(switched.runtime, "cpu");
    assert_eq!(harness.controller.get_settings().compute_device, "cpu");
}

#[tokio::test]
async fn background_servers_start_status_dashboard_http_and_clean_shutdown() {
    let harness = build_harness(vec![]);
    let ctrl = Arc::new(harness.controller);
    // Use ephemeral OS ports (0) so parallel test runs never collide.
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        history_api_port: Some(0),
        mcp_port: Some(0),
        remote_host_port: Some(0),
        meeting_dashboard_port: Some(0),
        invite_port: Some(0),
    });

    // Initially all servers are stopped.
    let init = ctrl.get_server_statuses();
    assert!(!init.history_api.running);
    assert!(!init.mcp_server.running);
    assert!(!init.remote_host.running);
    assert!(!init.meeting_dashboard.running);

    // Start History API, MCP server, and Remote Host.
    let hist = ctrl
        .set_server_enabled("history_api", true)
        .await
        .expect("start history_api");
    assert!(hist.running);
    assert!(
        hist.url
            .as_deref()
            .unwrap_or("")
            .starts_with("http://127.0.0.1:")
    );

    let mcp = ctrl
        .set_server_enabled("mcp_server", true)
        .await
        .expect("start mcp_server");
    assert!(mcp.running);

    let remote = ctrl
        .set_server_enabled("remote_host", true)
        .await
        .expect("start remote_host");
    assert!(remote.running);

    // Open Meeting Dashboard -> serves embedded Host/Guest SPA on GET /m/{token}!
    let links = ctrl
        .open_meeting_dashboard("mtg-test")
        .await
        .expect("open meeting dashboard");
    assert!(links.host_url.contains("/m/"));
    assert!(links.guest_url.contains("/m/"));

    // Verify GET /m/{token} actually serves the embedded HTML SPA over loopback HTTP.
    let stripped = links.host_url.strip_prefix("http://").expect("http url");
    let (host_port, req_path) = stripped.split_once('/').expect("url path");
    let mut stream = tokio::net::TcpStream::connect(host_port)
        .await
        .expect("connect to embedded dashboard");
    let req = format!("GET /{req_path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    tokio::io::AsyncWriteExt::write_all(&mut stream, req.as_bytes())
        .await
        .expect("write GET /m/{token}");
    let mut resp_bytes = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut resp_bytes)
        .await
        .expect("read dashboard response");
    let resp_text = String::from_utf8_lossy(&resp_bytes);
    assert!(
        resp_text.starts_with("HTTP/1.1 200"),
        "expected HTTP 200 from embedded meeting dashboard, got: {}",
        resp_text.lines().next().unwrap_or("")
    );
    assert!(
        resp_text.contains("<!DOCTYPE html>") || resp_text.contains("<html"),
        "expected embedded HTML SPA body on GET /m/{{token}}"
    );

    // Verify all 4 servers report running in get_server_statuses().
    let running = ctrl.get_server_statuses();
    assert!(running.history_api.running);
    assert!(running.mcp_server.running);
    assert!(running.remote_host.running);
    assert!(running.remote_host.fingerprint.is_some());
    assert!(running.meeting_dashboard.running);
    let base_host_url = running
        .meeting_dashboard
        .host_url
        .as_deref()
        .expect("dashboard host_url");
    assert_eq!(links.host_url, format!("{base_host_url}?history=mtg-test"));

    // Stop individual server cleanly.
    let stopped_hist = ctrl
        .set_server_enabled("history_api", false)
        .await
        .expect("stop history_api");
    assert!(!stopped_hist.running);
    assert!(!ctrl.get_server_statuses().history_api.running);

    // Full shutdown stops remaining running servers cleanly!
    let report = ctrl.shutdown();
    assert!(report.aborted_error.is_none());
    let after_shutdown = ctrl.get_server_statuses();
    assert!(!after_shutdown.history_api.running);
    assert!(!after_shutdown.mcp_server.running);
    assert!(!after_shutdown.remote_host.running);
    assert!(!after_shutdown.meeting_dashboard.running);
}

// ---------------------------------------------------------------------------
// Phase 8 Production IPC Contract & End-to-End Subsystem Tests
// ---------------------------------------------------------------------------

#[test]
fn phase8_p0_dto_camel_case_json_contracts_match_ui_ipc_ts() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // 1. check_for_updates -> UpdateCheckResult
    let upd = ctrl.check_for_updates().expect("check_for_updates");
    let upd_json = serde_json::to_value(&upd).expect("serialize UpdateCheckResult");
    for key in [
        "currentVersion",
        "latestVersion",
        "updateAvailable",
        "channel",
        "sourceConfigured",
        "releaseNotes",
        "checkedAt",
        "downloadUrl",
        "sha256",
        "stagedComponents",
    ] {
        assert!(
            upd_json.get(key).is_some(),
            "UpdateCheckResult missing camelCase key `{key}`: {upd_json}"
        );
    }
    assert!(upd_json["stagedComponents"].is_array());

    // 2. get_remote_status -> RemoteStatusInfo
    let remote = ctrl.get_remote_status();
    let remote_json = serde_json::to_value(&remote).expect("serialize RemoteStatusInfo");
    for key in [
        "pairedHostName",
        "pairedHostAddress",
        "connected",
        "viaTailscale",
        "hostModeEnabled",
        "hostBindPort",
        "hostFingerprint",
        "activePairingCode",
        "activePairingCodeExpiresAt",
        "pendingApproval",
        "connectedClients",
        "historyGrant",
        "mcpGrant",
    ] {
        assert!(
            remote_json.get(key).is_some(),
            "RemoteStatusInfo missing camelCase key `{key}`: {remote_json}"
        );
    }
    assert!(remote_json["connectedClients"].is_array());
    assert!(remote_json["historyGrant"]["active"].is_boolean());
    assert!(remote_json["mcpGrant"]["port"].is_number());

    // 3. create_backup_info / inspect_backup_info -> BackupArchiveInfo
    let backup_path = ctrl.paths().backups_dir.join("phase8-dto.owbackup");
    let created = ctrl
        .create_backup_info(Some(backup_path.clone()), false)
        .expect("create_backup_info");
    let created_json = serde_json::to_value(&created).expect("serialize BackupArchiveInfo");
    for key in [
        "filePath",
        "fileName",
        "format",
        "schemaVersion",
        "createdAt",
        "sizeBytes",
        "entryCount",
        "meetingCount",
        "dictionaryCount",
        "checksumValid",
        "sanitizerNotes",
    ] {
        assert!(
            created_json.get(key).is_some(),
            "BackupArchiveInfo missing camelCase key `{key}`: {created_json}"
        );
    }
    assert_eq!(created_json["format"], "owbackup");
    assert!(created_json["sanitizerNotes"].is_array());

    let inspected = ctrl
        .inspect_backup_info(&backup_path)
        .expect("inspect_backup_info");
    assert_eq!(inspected.file_name, "phase8-dto.owbackup");
    assert!(inspected.checksum_valid);

    // 4. get_diagnostics -> DiagnosticsSummary
    let diag = ctrl.get_diagnostics();
    let diag_json = serde_json::to_value(&diag).expect("serialize DiagnosticsSummary");
    for key in [
        "version",
        "platform",
        "packaged",
        "dataRoot",
        "dbSizeMb",
        "databaseOpen",
        "schemaVersion",
        "runtimeReady",
        "stagedRestartsPending",
        "credentialBackend",
        "credentialAvailable",
        "installedComponents",
        "pendingUpdateError",
        "bootstrapWarnings",
    ] {
        assert!(
            diag_json.get(key).is_some(),
            "DiagnosticsSummary missing camelCase key `{key}`: {diag_json}"
        );
    }

    // 5. export_walkthrough -> WalkthroughExportOutcome with fileName + content for MD
    let wt = ctrl
        .start_walkthrough("DTO Check Walkthrough".to_owned())
        .expect("start_walkthrough");
    let exp_md = ctrl
        .export_walkthrough(&wt.id, "markdown", None)
        .expect("export_walkthrough md");
    let exp_json = serde_json::to_value(&exp_md).expect("serialize WalkthroughExportOutcome");
    for key in [
        "walkthroughId",
        "format",
        "outputPath",
        "fileName",
        "bytesWritten",
        "content",
    ] {
        assert!(
            exp_json.get(key).is_some(),
            "WalkthroughExportOutcome missing camelCase key `{key}`: {exp_json}"
        );
    }
    assert_eq!(exp_md.format, "md");
    assert!(
        exp_md
            .content
            .as_deref()
            .unwrap_or("")
            .contains("DTO Check Walkthrough")
    );

    let exp_pdf = ctrl
        .export_walkthrough(&wt.id, "pdf", None)
        .expect("export_walkthrough pdf");
    assert_eq!(exp_pdf.format, "pdf");
    assert!(exp_pdf.content.is_none());
    assert!(exp_pdf.bytes_written > 0);
}

#[test]
fn phase8_app_breakdown_mic_test_and_hotkey_conflicts_with_fake_devices() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // 1. Real SQLite app breakdown returns empty when no dictations exist (no hardcoded VS Code/Notion!).
    let initial = ctrl
        .get_app_breakdown_stats()
        .expect("get_app_breakdown_stats");
    assert!(
        initial.is_empty(),
        "empty DB must return empty breakdown, got: {initial:?}"
    );

    harness.focus.set_current(Some(FocusSnapshot {
        app_name: "Code".to_owned(),
        app_id: "code.exe".to_owned(),
        ..Default::default()
    }));
    harness.speech.push_response(Ok(Transcript {
        text: "hello from phase eight rust".to_owned(),
        ..Default::default()
    }));
    ctrl.start_dictation().expect("start_dictation");
    std::thread::sleep(Duration::from_millis(60));
    let _ = ctrl.stop_dictation().expect("stop_dictation");
    let after = ctrl
        .get_app_breakdown_stats()
        .expect("get_app_breakdown_stats after dictation");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].app_name, "Code");
    assert_eq!(after[0].dictations, 1);
    assert_eq!(after[0].words, 5);
    assert!((after[0].percentage - 100.0).abs() < 0.01);

    // 2. Live mic test streams real `audio:level` events and stops cleanly.
    let started = ctrl.start_mic_test(None).expect("start_mic_test");
    assert!(started.active);
    assert!(!started.device_name.is_empty());
    std::thread::sleep(Duration::from_millis(80));
    let stopped = ctrl.stop_mic_test();
    assert!(stopped.stopped);
    assert!(
        harness
            .emitter
            .events()
            .iter()
            .any(|(name, payload)| name == "audio:level"
                && payload["source"] == "mic_test"
                && payload["rms"].is_number()),
        "test levels must remain separate from live dictation"
    );

    // 3. Hotkey conflict detection covers reserved shortcuts, duplicate bindings, self-exclusion, and mouse buttons.
    let reserved = ctrl.detect_hotkey_conflicts("Ctrl+C", None);
    assert!(!reserved.valid);
    assert!(reserved.conflicts.iter().any(|c| c.severity == "error"));

    let ui = ctrl
        .update_settings(UiAppSettingsPatch {
            meeting_toggle_hotkey: Some("Ctrl+Alt+Shift+F9".to_owned()),
            ..Default::default()
        })
        .expect("set meeting_toggle_hotkey");
    let dup = ctrl.detect_hotkey_conflicts(&ui.meeting_toggle_hotkey, None);
    assert!(!dup.valid);
    assert!(
        dup.conflicts
            .iter()
            .any(|c| c.conflicts_with.as_deref() == Some("Start / Stop Meeting Mode"))
    );

    let self_ok =
        ctrl.detect_hotkey_conflicts(&ui.meeting_toggle_hotkey, Some("meetingToggleHotkey"));
    assert!(self_ok.valid);

    let mouse_warn = ctrl.detect_hotkey_conflicts("mouse4", None);
    assert!(mouse_warn.valid);
    assert!(mouse_warn.conflicts.iter().any(|c| c.severity == "warning"));
}

#[tokio::test]
async fn phase8_actions_webhooks_and_cleanup_runner_consent_work() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // 1. Actions CRUD + CopyOnly execution (no confirmation prompt needed for copy).
    let created = ctrl
        .upsert_automation_action(openwhisper_app_lib::controller::AutomationActionInput {
            id: None,
            name: "Copy Only".to_owned(),
            kind: "copy".to_owned(),
            target: "clipboard".to_owned(),
            voice_trigger: "just copy".to_owned(),
            hotkey: Some("Ctrl+Alt+9".to_owned()),
            require_confirmation: false,
            enabled: true,
        })
        .expect("upsert_automation_action");
    assert_eq!(ctrl.list_automation_actions().len(), 1);

    // Action hotkey is now detected by conflict checker!
    let hk = ctrl.detect_hotkey_conflicts("Ctrl+Alt+9", None);
    assert!(!hk.valid);

    let test_res = ctrl
        .test_automation_action(&created.id, "hello action")
        .await
        .expect("test_automation_action");
    assert!(test_res.ok, "CopyOnly action should succeed: {test_res:?}");

    assert!(ctrl.delete_automation_action(&created.id));
    assert!(ctrl.list_automation_actions().is_empty());

    // 2. Hooks are covered in `hooks.rs`.

    // 3. Installed agents discovery + staged consent apply (`a13-cleanup-agent-apply-and-consent`).
    // Never run a real agent's --version or auth probes on the tester's machine.
    let probe = ow_ai::agents::FakeProcessProbe::new();
    probe.register(
        "/fixtures/claude",
        vec!["--version".into()],
        ow_ai::agents::ProbeOutput {
            exit_code: Some(0),
            stdout: "Claude Code 2.4.1".into(),
            stderr: String::new(),
        },
    );
    let candidates = std::collections::BTreeMap::from([(
        "claude_code".to_owned(),
        vec![std::path::PathBuf::from("/fixtures/claude")],
    )]);
    let discovery = ow_ai::agents::AgentDiscovery::with_candidates(Arc::new(probe), candidates);
    let agents = openwhisper_app_lib::adapters::discover_installed_agents_with(Arc::new(discovery));
    assert!(
        agents
            .iter()
            .any(|agent| agent.id == "claude_code" && agent.available)
    );

    let needs_consent = ctrl
        .apply_cleanup_runner(
            "installed-agent".to_owned(),
            "claude-sonnet-4-5".to_owned(),
            Some("claude_code".to_owned()),
            false,
        )
        .expect("apply_cleanup_runner without consent");
    assert!(!needs_consent.applied);
    assert!(needs_consent.requires_consent);
    assert!(needs_consent.destination_label.contains("Claude"));

    let approved = ctrl
        .apply_cleanup_runner(
            "installed-agent".to_owned(),
            "claude-sonnet-4-5".to_owned(),
            Some("claude_code".to_owned()),
            true,
        )
        .expect("apply_cleanup_runner with consent");
    assert!(approved.applied);
    assert!(!approved.requires_consent);
    assert_eq!(approved.settings.cleanup_provider, "installed-agent");

    // 4. Updater download validation rejects insecure URLs & invalid checksums cleanly.
    let bad_url = ctrl.download_and_apply_update(
        "http://evil.example.com/update.zip".to_owned(),
        "a".repeat(64),
        "0.2.0".to_owned(),
    );
    assert!(!bad_url.started);
    let bad_sha = ctrl.download_and_apply_update(
        "https://releases.example.com/update.zip".to_owned(),
        "not-a-sha".to_owned(),
        "0.2.0".to_owned(),
    );
    assert!(!bad_sha.started);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase8_remote_pairing_host_codes_grants_and_transfers_work() {
    let harness = build_harness(vec![]);
    let ctrl = Arc::new(harness.controller);
    ctrl.servers()
        .set_port_overrides(openwhisper_app_lib::servers::ServerPortOverrides {
            history_api_port: Some(0),
            mcp_port: Some(0),
            remote_host_port: Some(0),
            meeting_dashboard_port: Some(0),
            invite_port: Some(0),
        });

    // Enable Host Mode (loopback TLS + UDP responder) and generate a 6-digit pairing code.
    let host_status = ctrl
        .set_remote_host_mode(true)
        .await
        .expect("enable remote host mode");
    assert!(host_status.host_mode_enabled);
    assert!(host_status.host_fingerprint.is_some());
    assert_eq!(
        ctrl.get_server_statuses().remote_host.url,
        format!("tls://127.0.0.1:{}", host_status.host_bind_port)
    );

    let pair_code = ctrl
        .generate_remote_pair_code()
        .expect("generate_remote_pair_code");
    assert_eq!(pair_code.code.len(), 6);

    // Pair with the running localhost host using the real 6-digit code!
    let addr = format!("127.0.0.1:{}", host_status.host_bind_port);
    let paired_challenge = ctrl
        .request_remote_pair(
            addr.clone(),
            Some("Local-GPU-Host".to_owned()),
            Some(pair_code.code.clone()),
            Some(false),
        )
        .await
        .expect("pair with real 6-digit code");
    assert_eq!(paired_challenge.status, "paired");

    let status_after_pair = ctrl.get_remote_status();
    assert_eq!(
        status_after_pair.paired_host_name.as_deref(),
        Some("Local-GPU-Host")
    );
    assert_eq!(status_after_pair.connected_clients.len(), 1);

    // Real TLS SAS pairing cancel-on-close (`a18-pairing-request-ends-with-page`) against live local host.
    let sas = ctrl
        .request_remote_pair(addr.clone(), Some("Local-GPU-Host".to_owned()), None, None)
        .await
        .expect("request real TLS SAS pair");
    assert_eq!(sas.status, "awaiting_sas");
    assert!(!sas.sas_code.is_empty());
    let after_cancel = ctrl
        .confirm_remote_pair(&sas.request_id, false)
        .expect("cancel SAS pair");
    assert_eq!(
        after_cancel.paired_host_name.as_deref(),
        Some("Local-GPU-Host")
    );

    // 15-minute peer history grant + list_peer_history + MCP grant + revoke.
    ctrl.save_scratchpad_entry("Peer Note".to_owned(), "Shared history item".to_owned())
        .expect("save peer history fixture");
    let with_hist = ctrl
        .grant_remote_session("history", None, Some(15))
        .expect("grant history session");
    assert!(with_hist.history_grant.active);
    let peer_items = ctrl.list_peer_history(Some(10)).expect("list_peer_history");
    assert_eq!(peer_items.len(), 1);
    assert_eq!(peer_items[0].text, "Shared history item");

    let with_mcp = ctrl
        .grant_remote_session("mcp", None, Some(15))
        .expect("grant mcp session");
    assert!(with_mcp.mcp_grant.active);
    // Granting access alone does not start the listener or issue a host token.
    assert!(with_mcp.mcp_grant.host_token.is_none());

    let revoked = ctrl
        .revoke_remote_session("history")
        .expect("revoke history");
    assert!(!revoked.history_grant.active);
    assert!(ctrl.list_peer_history(Some(10)).unwrap().is_empty());
    ctrl.grant_remote_session("history", None, Some(15))
        .expect("grant again");
    assert_eq!(ctrl.list_peer_history(Some(10)).unwrap().len(), 1);
    ctrl.revoke_remote_session("history").expect("revoke again");

    // Real ManualRecordSync transfer & bring-back over TLS (`a17-retention`).
    ctrl.servers().set_remote_host_keep_records(true);
    let entries = ctrl
        .query_history(Default::default())
        .expect("query_history");
    let tx = ctrl
        .transfer_remote_records(vec![entries[0].id.clone()], "dictation", false)
        .expect("transfer_remote_records");
    assert_eq!(tx.transferred, 1, "{}", tx.message);
    // Sharing a copy keeps the original. Only a missing dictation counts as restored.
    let unchanged = ctrl
        .bring_back_remote_dictations()
        .expect("check local copy");
    assert_eq!(unchanged.returned, 0);
    assert!(unchanged.message.contains("No new dictations"));
    let id = &entries[0].id;
    assert!(ctrl.delete_history_entry(id).unwrap());
    let brought = ctrl
        .bring_back_remote_dictations()
        .expect("bring_back_remote_dictations");
    assert_eq!(brought.returned, 1, "{}", brought.message);
    assert_eq!(
        ctrl.get_history_entry(id).unwrap().unwrap().text,
        "Shared history item"
    );

    // Forget host & stop host mode cleanly.
    let forgotten = ctrl.forget_remote_host().expect("forget_remote_host");
    assert!(forgotten.paired_host_name.is_none());
    let _ = ctrl.set_remote_host_mode(false).await;
    let _ = ctrl.shutdown();
}

#[test]
fn unavailable_walkthrough_auto_mode_keeps_recording_and_reports_manual_mode() {
    use ow_platform::capture::FakeScreenCapture;

    for (missing_hook, denied, reason) in [
        (true, false, "watch for clicks"),
        (false, false, "find a screen"),
        (false, true, "Screen Recording permission"),
    ] {
        let h = build_harness(vec![]);
        h.hotkeys.set_mouse_available(!missing_hook);
        if denied {
            h.hotkeys.deny_walkthrough_screen_access();
        }
        let ctrl = Arc::new(if missing_hook || denied {
            h.controller
        } else {
            h.controller
                .with_screen_capture(Arc::new(FakeScreenCapture::with_layout(vec![], vec![])))
        });
        ctrl.patch_core_settings(
            serde_json::json!({"walkthrough_auto_mode":true})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        let guide = ctrl
            .start_interactive_walkthrough("Manual fallback".into(), true, None)
            .unwrap();
        assert_eq!(guide.status, "capturing");
        assert!(!guide.auto_mode);
        assert!(
            ctrl.core_settings_snapshot()
                .walkthroughs
                .walkthrough_auto_mode
        );
        assert!(!h.hotkeys.inject_walkthrough_click(20, 20));
        let events = h.emitter.events();
        assert!(events.iter().any(|(name, data)| name == "toast"
            && data["tone"] == "warning"
            && data["message"].as_str().is_some_and(|s| s.contains(reason))));
        assert!(events.iter().any(|(name, data)| name == "walkthrough:panel"
            && data["walkthroughId"] == guide.id
            && data["autoMode"] == false));
        assert!(ctrl.event_bus().since(0, None).0.iter().any(|ev| matches!(
            &ev.app_event,
            Some(ow_core::AppEvent::WalkthroughStarted {
                auto_mode: false,
                ..
            })
        )));
        if missing_hook || denied {
            let snapped = ctrl.capture_walkthrough_shot(&guide.id, None).unwrap();
            assert_eq!(snapped.shot_count, 1);
            assert!(!snapped.auto_mode);
        }
        ctrl.cancel_walkthrough(&guide.id).unwrap();
        let _ = ctrl.shutdown();
    }
}

#[test]
fn auto_walkthrough_uses_only_session_clicks_and_cancels_pending_shots() {
    let harness = build_harness(vec![]);
    let ctrl = std::sync::Arc::new(harness.controller);
    assert!(!harness.hotkeys.inject_walkthrough_click(20, 20));
    let wt = ctrl
        .start_interactive_walkthrough("Auto test".into(), true, None)
        .unwrap();
    assert!(wt.auto_mode);
    assert!(harness.hotkeys.inject_walkthrough_click(20, 20));
    ctrl.pause_walkthrough(&wt.id, true).unwrap();
    assert!(harness.hotkeys.inject_walkthrough_click(21, 21));
    ctrl.pause_walkthrough(&wt.id, false).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(450));
    assert_eq!(ctrl.get_walkthrough_detail(&wt.id).unwrap().shot_count, 0);
    assert!(harness.hotkeys.inject_walkthrough_click(20, 20));
    assert!(harness.hotkeys.inject_walkthrough_click(22, 22));
    for _ in 0..100 {
        if ctrl.get_walkthrough_detail(&wt.id).unwrap().shot_count > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(ctrl.get_walkthrough_detail(&wt.id).unwrap().shot_count, 1);
    ctrl.cancel_walkthrough(&wt.id).unwrap();
    assert!(!harness.hotkeys.inject_walkthrough_click(20, 20));
    let _ = ctrl.shutdown();
}

#[tokio::test]
async fn phase8_walkthrough_snap_markup_writeup_and_meeting_controls_work() {
    let harness = build_harness(vec![ConsentDecision::Approved; 2]);
    let ctrl = &harness.controller;

    // 1. Walkthrough simulated Snap capture + PNG markup + AI write-up versioning + screenshot-embedded export + delete.
    let wt = ctrl
        .start_walkthrough("Snap E2E Guide".to_owned())
        .expect("start_walkthrough");
    let snapped = ctrl
        .capture_walkthrough_shot(
            &wt.id,
            Some(openwhisper_app_lib::controller::CaptureRegionInput {
                x: 0,
                y: 0,
                width: 64,
                height: 48,
            }),
        )
        .expect("capture_walkthrough_shot");
    assert_eq!(snapped.shots.len(), 1);
    let shot = &snapped.shots[0];
    assert!(
        shot.image_data_url
            .as_deref()
            .unwrap_or("")
            .starts_with("data:image/png;base64,")
    );
    assert!(std::path::Path::new(shot.image_path.as_deref().unwrap_or("")).is_file());

    let marked = ctrl
        .save_walkthrough_shot_markup(
            &wt.id,
            &shot.id,
            shot.image_data_url.clone().unwrap(),
            "Highlighted submit button".to_owned(),
        )
        .expect("save_walkthrough_shot_markup");
    assert_eq!(
        marked.shots[0].annotation_summary,
        "Highlighted submit button"
    );

    let runner = Arc::new(ow_ai::agents::FakeAgentRunner::new());
    ctrl.set_installed_agent_runner(Some(runner.clone()));
    let outcome = |md: &str| ow_ai::agents::PassOutcome {
        ok: true,
        text: md.into(),
        error: String::new(),
        canceled: false,
        usage: serde_json::Value::Null,
    };
    runner.push_outcome(outcome(
        "# First guide\n\n![Step](shot-2.png)\n\n![Other](../../secret.png)",
    ));
    let written = ctrl
        .generate_walkthrough_writeup(&wt.id, "Concise Runbook".to_owned(), None)
        .expect("generate_walkthrough_writeup")
        .expect("walkthrough present");
    assert_eq!(written.writeup_versions.len(), 2);
    assert_eq!(written.active_writeup_version, Some(2));
    assert!(!written.writeup_markdown.contains("secret.png"));
    assert_eq!(runner.document_images.lock().unwrap()[0].len(), 1);
    assert!(
        runner.recorded_requests()[0]
            .user_prompt
            .contains("shot-2.png")
    );
    assert_eq!(runner.recorded_requests()[0].agent_id, "claude_code");
    runner.push_outcome(outcome("# Second guide"));
    ctrl.generate_walkthrough_writeup(&wt.id, "Walkthrough".into(), None)
        .unwrap();
    for (version, phrase) in [
        (1, "Snap E2E Guide"),
        (2, "First guide"),
        (3, "Second guide"),
    ] {
        ctrl.copy_walkthrough(&wt.id, ow_core::WalkthroughCopyFormat::Agent, Some(version))
            .unwrap();
        let text = harness.clipboard.read_text().unwrap().unwrap();
        assert!(text.contains(phrase), "{text}");
        if version == 2 {
            assert!(
                text.contains(marked.shots[0].image_path.as_ref().unwrap()),
                "{text}"
            );
        }
    }
    assert!(
        ctrl.generate_walkthrough_writeup(&wt.id, "Walkthrough".into(), None)
            .is_err()
    );
    assert_eq!(
        ctrl.get_walkthrough_detail(&wt.id)
            .unwrap()
            .writeup_versions
            .len(),
        3
    );
    let edit = serde_json::json!({
        "activeWriteupVersion": 2,
        "writeupMarkdown":"# My revision",
        "expectedMarkdown":written.writeup_markdown,
    });
    ctrl.update_walkthrough(&wt.id, edit.clone()).unwrap();
    assert!(ctrl.update_walkthrough(&wt.id, edit).is_err());
    let folder = ctrl.paths().walkthroughs_dir.join(&wt.id);
    assert_eq!(
        std::fs::read_to_string(folder.join("write-up-1.md"))
            .unwrap()
            .trim(),
        "# My revision"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("write-up.md"))
            .unwrap()
            .trim(),
        "# Second guide"
    );
    ctrl.set_installed_agent_runner(None);

    let pdf_exp = ctrl
        .export_walkthrough(&wt.id, "pdf", None)
        .expect("export_walkthrough with embedded PNG");
    assert!(pdf_exp.bytes_written > 0);
    assert!(ctrl.delete_walkthrough(&wt.id).expect("delete_walkthrough"));
    assert!(ctrl.get_walkthrough_detail(&wt.id).is_none());

    // 2. Meeting full controls: start with capture_system_audio=false, pause/resume, mid-meeting insights,
    //    stop, edit title/notes, export MD/TXT/JSON/ZIP, custom report, Q&A, desktop-only openai_speakers, delete.
    let m = ctrl
        .start_meeting_with_options("Phase 8 Standup".to_owned(), false, false)
        .await
        .expect("start_meeting_with_options");
    let _ = ctrl.pause_meeting(&m.id).expect("pause_meeting");
    let _ = ctrl.resume_meeting(&m.id).expect("resume_meeting");

    let ins_off = ctrl
        .set_meeting_insights_enabled(&m.id, false)
        .await
        .expect("set_meeting_insights_enabled false");
    assert!(!ins_off.enabled);

    let _ = ctrl.stop_meeting(&m.id).await.expect("stop_meeting");

    let edited = ctrl
        .update_meeting(
            &m.id,
            openwhisper_app_lib::controller::MeetingUpdatePatch {
                title: Some("Phase 8 Renamed Standup".to_owned()),
                notes: Some("Shipped all 44 IPC commands.".to_owned()),
                ..Default::default()
            },
        )
        .expect("update_meeting")
        .expect("meeting exists");
    assert_eq!(edited.title, "Phase 8 Renamed Standup");

    for fmt in ["md", "txt", "json", "zip"] {
        let exp = ctrl
            .export_meeting(&m.id, fmt, None)
            .expect("export_meeting");
        assert!(exp.bytes_written > 0);
        assert!(std::path::Path::new(&exp.output_path).is_file());
    }

    // The scripted gate approves the report and the follow-up question.
    ctrl.set_api_key("openrouter", "test-key-for-mock-only")
        .unwrap();
    harness
        .llm
        .push_text_reply("# Decisions\n\nShip on Friday.");
    let report = ctrl
        .generate_meeting_report(&m.id, "Summarize key decisions".to_owned())
        .await
        .expect("generate_meeting_report");
    assert_eq!(report.markdown, "# Decisions\n\nShip on Friday.");
    assert_eq!(report.title, "Decisions");

    let qa = ctrl
        .ask_meeting_question(&m.id, "What shipped?".to_owned())
        .await
        .expect("ask_meeting_question");
    assert!(!qa.answer.is_empty());

    // Explicit desktop-only OpenAI speaker pass refuses cleanly when loopback.wav does not exist.
    let sp_res = ctrl
        .rerun_meeting_step(&m.id, "openai_speakers")
        .await
        .expect("rerun_meeting_step openai_speakers");
    assert!(!sp_res.ok);

    assert!(
        ctrl.list_recoverable_meetings()
            .expect("list_recoverable_meetings")
            .is_empty()
    );
    assert!(ctrl.delete_meeting(&m.id).expect("delete_meeting"));
    assert!(
        ctrl.get_meeting_detail(&m.id)
            .expect("get deleted")
            .is_none()
    );
}

#[test]
fn walkthrough_copy_uses_the_full_assigned_screenshot() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    let id = ctrl.start_walkthrough("Screenshot copy".into()).unwrap().id;
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    let guide = ctrl.stop_walkthrough(&id).unwrap().unwrap();
    let shot = &guide.shots[0];
    let file = std::path::PathBuf::from(shot.image_path.as_ref().unwrap());
    let bytes = std::fs::read(&file).unwrap();
    ctrl.copy_walkthrough_screenshot(&id, 1, &shot.id).unwrap();
    assert_eq!(h.clipboard.image_png(), Some(bytes));
    let files = h.clipboard.files();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
    assert_eq!(
        h.clipboard.read_text().unwrap().unwrap(),
        files[0].display().to_string()
    );
    h.clipboard.simulate_external_copy("untouched");
    assert!(
        ctrl.copy_walkthrough_screenshot(&id, 1, "../outside.png")
            .is_err()
    );
    assert!(ctrl.copy_walkthrough_screenshot(&id, 2, &shot.id).is_err());
    std::fs::write(file, b"broken").unwrap();
    assert!(ctrl.copy_walkthrough_screenshot(&id, 1, &shot.id).is_err());
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("untouched")
    );
    let _ = ctrl.shutdown();
}

#[test]
fn walkthrough_markup_failure_preserves_cached_and_reopened_guide_then_retries() {
    use ow_walkthrough::desktop::UiWalkthroughDetail;
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    let id = ctrl.start_walkthrough("Markup retry".into()).unwrap().id;
    let captured = ctrl.capture_walkthrough_shot(&id, None).unwrap();
    let url = captured.shots[0].image_data_url.clone().unwrap();
    ctrl.stop_walkthrough(&id).unwrap();
    let prior = ctrl.get_walkthrough_detail(&id).unwrap();
    let folder = ctrl.paths().walkthroughs_dir.join(&id);
    let before = UiWalkthroughDetail::load(&folder).unwrap();
    let manifest = std::fs::read(folder.join("walkthrough.json")).unwrap();
    let save =
        |url| ctrl.save_walkthrough_shot_markup(&id, &prior.shots[0].id, url, "1 arrow".into());
    // A PNG signature without any pixel data must never reach the board.
    assert!(save("data:image/png;base64,iVBORw0KGgo=".into()).is_err());
    assert_eq!(ctrl.get_walkthrough_detail(&id).unwrap(), prior);
    assert!(!folder.join("shot-2.png").exists());

    // Block one destination without relying on platform permission behavior.
    let docx = folder.join("walkthrough.docx");
    let held = folder.join("held.docx");
    std::fs::rename(&docx, &held).unwrap();
    std::fs::create_dir(&docx).unwrap();
    assert!(save(url.clone()).is_err());
    std::fs::remove_dir(&docx).unwrap();
    std::fs::rename(&held, &docx).unwrap();
    assert_eq!(ctrl.get_walkthrough_detail(&id).unwrap(), prior);
    assert_eq!(UiWalkthroughDetail::load(&folder).unwrap(), before);
    assert_eq!(
        std::fs::read(folder.join("walkthrough.json")).unwrap(),
        manifest
    );
    assert!(!folder.join("shot-2.png").exists());

    let saved = save(url).unwrap();
    let reopened = UiWalkthroughDetail::load(&folder).unwrap();
    assert_eq!(reopened.shots[0].annotation_summary, "1 arrow");
    assert_eq!(reopened.shots[0].image_path, saved.shots[0].image_path);
    assert!(
        reopened.shots[0]
            .image_path
            .as_ref()
            .unwrap()
            .ends_with("shot-2.png")
    );
    assert!(folder.join("shot-1.png").exists());
    assert!(
        std::fs::read_to_string(folder.join("walkthrough.md"))
            .unwrap()
            .contains("shot-2.png")
    );
    assert!(
        std::fs::read_to_string(folder.join("walkthrough.original.json"))
            .unwrap()
            .contains("shot-1.png")
    );
    let _ = ctrl.shutdown();
}

#[test]
fn walkthrough_documents_clipboard_review_and_safe_delete() {
    use ow_core::WalkthroughCopyFormat::{Agent, AgentTask, Both, Word};
    use ow_walkthrough::desktop::WalkthroughDocumentAction::{OpenPdf, OpenWord, Reveal};
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    h.clipboard.simulate_external_copy("unchanged");
    let id = ctrl.start_walkthrough("Automated guide".into()).unwrap().id;
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    ctrl.stop_walkthrough(&id).unwrap();
    assert_eq!(
        h.clipboard.read_text().unwrap().as_deref(),
        Some("unchanged")
    );
    let id = ctrl
        .start_interactive_walkthrough("Print settings".into(), false, None)
        .unwrap()
        .id;
    assert!(ctrl.walkthrough_document_path(&id, 1, OpenPdf).is_err());
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    let mut guide = ctrl.stop_interactive_walkthrough(&id).unwrap().unwrap();
    let folder = ctrl.paths().walkthroughs_dir.join(&id);
    for (action, name) in [
        (OpenPdf, "walkthrough.pdf"),
        (Reveal, "walkthrough.pdf"),
        (OpenWord, "walkthrough.docx"),
    ] {
        assert_eq!(
            ctrl.walkthrough_document_path(&id, 1, action)
                .unwrap()
                .canonicalize()
                .unwrap(),
            folder.join(name).canonicalize().unwrap()
        );
    }
    assert!(ctrl.walkthrough_document_path(&id, 2, OpenPdf).is_err());
    assert!(
        ctrl.walkthrough_document_path("../outside", 1, Reveal)
            .is_err()
    );
    assert_eq!(guide.copied, Some(true));
    assert_eq!(h.clipboard.files(), [folder.join("walkthrough.pdf")]);
    for file in [
        "walkthrough.json",
        "walkthrough.pdf",
        "walkthrough.docx",
        "walkthrough.md",
        "shot-1.png",
        "audio.wav",
    ] {
        assert!(folder.join(file).is_file(), "{file} missing");
    }
    guide.shots[0].narration = "Open preferences.".into();
    guide.shots[0].image_path = Some("outside.png".into());
    let patch = serde_json::json!({"shots":guide.shots,"trailingNarration":"Done."});
    ctrl.update_walkthrough(&id, patch).unwrap();
    ctrl.copy_walkthrough(&id, Both, None).unwrap();
    let text = h.clipboard.read_text().unwrap().unwrap();
    assert!(
        text.contains("Open preferences.")
            && text.contains("Done.")
            && text.contains("shot-1.png")
            && !text.contains("outside.png"),
        "{text}"
    );
    assert_eq!(h.clipboard.files(), [folder.join("walkthrough.pdf")]);
    assert!(folder.join("walkthrough.original.json").is_file());
    ctrl.copy_walkthrough(&id, Word, None).unwrap();
    assert_eq!(h.clipboard.files(), [folder.join("walkthrough.docx")]);
    ctrl.copy_walkthrough(&id, AgentTask, None).unwrap();
    assert!(
        h.clipboard
            .read_text()
            .unwrap()
            .unwrap()
            .contains("walkthrough.pdf")
    );
    assert!(h.clipboard.files().is_empty());
    guide.shots[0].included = false;
    ctrl.update_walkthrough(&id, serde_json::json!({"shots":guide.shots}))
        .unwrap();
    ctrl.copy_walkthrough(&id, Agent, None).unwrap();
    let text = h.clipboard.read_text().unwrap().unwrap();
    assert!(
        text.contains("Open preferences.") && !text.contains("shot-1.png"),
        "{text}"
    );
    assert!(
        ctrl.update_walkthrough(&id, serde_json::json!({"shots":[]}))
            .is_err()
    );
    let reopened = ow_walkthrough::desktop::UiWalkthroughDetail::load(&folder).unwrap();
    assert_eq!(reopened.trailing_narration, "Done.");
    assert_eq!(reopened.copied, None);
    std::fs::remove_file(folder.join("walkthrough_meta.json")).unwrap();
    let python = ow_walkthrough::desktop::UiWalkthroughDetail::load(&folder).unwrap();
    assert_eq!(python.shots[0].narration, "Open preferences.");
    assert!(!python.shots[0].included);
    let extra = folder.join("unrelated.txt");
    std::fs::write(&extra, "preserve").unwrap();
    assert!(ctrl.delete_walkthrough(&id).is_err());
    assert!(ctrl.get_walkthrough_detail(&id).is_some());
    assert!(extra.exists());
    std::fs::remove_file(extra).unwrap();
    assert!(ctrl.delete_walkthrough(&id).unwrap());
    assert!(!folder.exists());

    let id = ctrl
        .start_interactive_walkthrough("Retry copy".into(), false, None)
        .unwrap()
        .id;
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    h.clipboard.fail_next_write("busy");
    let done = ctrl.stop_interactive_walkthrough(&id).unwrap().unwrap();
    assert_eq!(done.copied, Some(false));
    assert!(
        ctrl.paths()
            .walkthroughs_dir
            .join(id)
            .join("walkthrough.pdf")
            .is_file()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_a_walkthrough_uses_the_saved_guide_and_preserves_the_clipboard() {
    use ow_automation::actions::walkthrough::Destination;
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let id = ctrl
        .start_interactive_walkthrough("Project setup".into(), false, None)
        .unwrap()
        .id;
    ctrl.capture_walkthrough_shot(&id, None).unwrap();
    let mut guide = ctrl.stop_interactive_walkthrough(&id).unwrap().unwrap();
    guide.shots[0].narration = "Save the search.".into();
    ctrl.update_walkthrough(&id, serde_json::json!({"shots":guide.shots}))
        .unwrap();
    h.clipboard.simulate_external_copy("keep me");
    let folder = h._temp.path().to_string_lossy().into_owned();
    let destination: Destination = serde_json::from_value(serde_json::json!({
        "target":"codex","folder":folder,"remember":true
    }))
    .unwrap();
    assert!(
        ctrl.send_walkthrough_to_agent(id.clone(), 10, destination.clone())
            .await
            .is_err()
    );
    assert!(h.agents.recorded_prompts().is_empty());
    let reply = ctrl
        .send_walkthrough_to_agent(id.clone(), 1, destination)
        .await
        .unwrap();
    assert_eq!(reply, "Sent to Codex.");
    let prompts = h.agents.recorded_prompts();
    assert_eq!(prompts.len(), 1);
    let text = &prompts[0].1;
    assert!(text.starts_with("Carry out the tasks and changes"));
    assert!(text.contains("Save the search."));
    let root = ctrl.paths().walkthroughs_dir.join(id);
    // Windows may use an 8.3 alias for the temporary folder in the Markdown.
    let pdf = text
        .lines()
        .find_map(|s| s.strip_prefix("The same walkthrough as a PDF: "))
        .unwrap();
    let image = text
        .lines()
        .find_map(|s| s.split_once("]("))
        .unwrap()
        .1
        .strip_suffix(')')
        .unwrap()
        .trim_matches(['<', '>']);
    for (name, path) in [("walkthrough.pdf", pdf), ("shot-1.png", image)] {
        assert!(std::path::Path::new(path).is_absolute());
        assert_eq!(
            std::fs::canonicalize(path).unwrap(),
            root.join(name).canonicalize().unwrap()
        );
    }
    assert_eq!(
        ctrl.core_settings_snapshot()
            .walkthroughs
            .walkthrough_send_folders,
        [folder]
    );
    assert_eq!(h.clipboard.read_text().unwrap().as_deref(), Some("keep me"));
}

#[test]
fn walkthrough_retention_prunes_only_eligible_finished_guides_in_the_confirmed_library() {
    use std::fs;
    use std::time::SystemTime;
    let h = build_harness(vec![]);
    let c = &h.controller;
    let policy = c.walkthrough_retention();
    assert_eq!(policy.days, 0);
    let root = &policy.root;
    let age = |id: &str| {
        fs::File::options()
            .write(true)
            .open(root.join(id).join("walkthrough.json"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(40 * 86_400))
            .unwrap();
    };
    let guide = |name: &str| {
        let id = c.start_walkthrough(name.into()).unwrap().id;
        c.capture_walkthrough_shot(&id, None).unwrap();
        c.stop_walkthrough(&id).unwrap();
        id
    };
    let old = guide("Expired");
    let recent = guide("Changed recently");
    let extra = guide("Extra files");
    let draft = guide("Interrupted");
    for id in [&old, &extra, &draft] {
        age(id);
    }
    fs::write(root.join(&extra).join("user.txt"), "leave this alone").unwrap();
    fs::write(root.join(&draft).join("draft.json"), "{}").unwrap();
    let shots = root.join("screenshots");
    fs::create_dir_all(&shots).unwrap();
    fs::write(shots.join("shot-1.png"), "standalone").unwrap();
    assert!(c.prune_walkthroughs(None).unwrap().removed.is_empty());
    assert!(c.prune_walkthroughs(Some((&policy, 3651))).is_err());
    assert_eq!(c.walkthrough_retention(), policy);
    let report = c.prune_walkthroughs(Some((&policy, 30))).unwrap();
    assert_eq!(report.removed, std::slice::from_ref(&old));
    assert_eq!(report.skipped, 1);
    assert_eq!(c.walkthrough_retention().days, 30);
    assert!(!root.join(&old).exists());
    assert!(c.get_walkthrough_detail(&old).is_none());
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(k, v)| k == "walkthrough:removed" && v["ids"][0] == old)
    );
    assert!(c.prune_walkthroughs(Some((&policy, 7))).is_err());
    assert_eq!(c.walkthrough_retention().days, 30);
    assert!(root.join(&recent).is_dir());
    age(&recent);
    assert_eq!(c.prune_walkthroughs(None).unwrap().removed, [recent]);
    assert!(root.join(draft).join("walkthrough.json").is_file());
    assert!(root.join(extra).join("user.txt").is_file());
    assert!(shots.join("shot-1.png").is_file());
    c.prune_walkthroughs(Some((&c.walkthrough_retention(), 0)))
        .unwrap();
    assert_eq!(c.walkthrough_retention().days, 0);
    let new_root = h._temp.path().join("new-library");
    c.set_save_folder("captures", &new_root.to_string_lossy(), false)
        .unwrap();
    assert!(c.prune_walkthroughs(Some((&policy, 7))).is_err());
    assert!(!new_root.join("retention.json").exists());
}

#[test]
fn walkthrough_styles_persist_and_one_off_edits_keep_the_selected_prompt() {
    use ow_walkthrough::library::{PromptEdit, default_style};
    let h = common::make_harness(vec![], true);
    let c = &h.controller;
    let save = |name: &str, instructions: &str, preserve_prompt| {
        c.edit_walkthrough_prompt(PromptEdit::Save {
            name: name.into(),
            instructions: instructions.into(),
            preserve_prompt,
        })
    };
    let state = save("Checklist", "  Make a checklist.  ", false).unwrap();
    assert_eq!(state.instructions, "Make a checklist.");
    assert_eq!(state.styles.len(), 6);
    let id = state.styles.last().unwrap().id.clone();
    let again = save("CHECKLIST", "Keep names.", true).unwrap();
    assert_eq!(again.instructions, state.instructions);
    assert_eq!(again.styles.len(), 6);
    assert_eq!(again.styles.last().unwrap().id, id);
    let disk = std::fs::read_to_string(c.paths().settings_file()).unwrap();
    assert!(disk.contains("Keep names.") && disk.contains("Make a checklist."));
    assert!(save("Walkthrough", "Replace", false).is_err());
    assert!(
        c.edit_walkthrough_prompt(PromptEdit::Delete {
            id: default_style().id
        })
        .is_err()
    );
    let state = c
        .edit_walkthrough_prompt(PromptEdit::Delete { id })
        .unwrap();
    assert_eq!(state.styles.len(), 5);
    assert_eq!(state.instructions, "Make a checklist.");
    let state = c
        .edit_walkthrough_prompt(PromptEdit::Use {
            instructions: default_style().instructions,
        })
        .unwrap();
    assert!(state.instructions.is_empty());
    assert!(
        !std::fs::read_to_string(c.paths().settings_file())
            .unwrap()
            .contains("Keep names.")
    );
}

/// Exercise the actual short-lived listener, including both routes on its port.
/// No credentials, profiles or services outside the test are used.
#[tokio::test]
async fn paired_mcp_listener_only_offers_local_saved_reads() {
    use openwhisper_app_lib::servers::LoopbackMcpListener;
    use ow_automation::hooks::EventBus;
    use ow_db::{Database, HistoryRepository, NewHistoryEntry};
    use ow_remote::mcp_session::McpListenerPort;
    use serde_json::{Value, json};

    let db = Database::in_memory().unwrap();
    let history = HistoryRepository::new(db.clone());
    for (id, origin) in [("host-note", None), ("other-note", Some("other"))] {
        history
            .insert(NewHistoryEntry {
                id: Some(id.into()),
                raw_text: id.into(),
                metadata_json: origin.map(|id| json!({"origin_device_id":id}).to_string()),
                ..Default::default()
            })
            .unwrap();
    }
    let server = LoopbackMcpListener::new(db, EventBus::new(16, 0), 0);
    server.start();
    let token = server.local_token().unwrap();
    let base = format!(
        "http://127.0.0.1:{}",
        server.status()["port"].as_u64().unwrap()
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let rpc = |method: &str, params: Value| {
        client
            .post(format!("{base}/mcp"))
            .bearer_auth(&token)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
    };
    let response: Value = rpc("tools/list", json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<_> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"get_transcription"));
    for name in [
        "start_dictation",
        "tag_transcription",
        "annotate_record",
        "retitle_meeting",
        "update_settings",
    ] {
        assert!(!names.contains(&name));
    }
    let result: Value = rpc(
        "tools/call",
        json!({"name":"list_transcriptions","arguments":{}}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert!(result.to_string().contains("host-note"));
    assert!(!result.to_string().contains("other-note"));
    for (name, arguments) in [
        (
            "get_transcription",
            json!({"record_id":"other-note","include_remote":true}),
        ),
        (
            "tag_transcription",
            json!({"record_id":"host-note","add":"changed"}),
        ),
    ] {
        let denied: Value = rpc("tools/call", json!({"name":name,"arguments":arguments}))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(denied["error"].is_object() || denied["result"]["isError"] == true);
    }
    assert!(history.get("host-note").unwrap().unwrap().tags.is_empty());
    let response = client
        .get(format!(
            "{base}/v1/transcriptions/other-note?include_remote=true"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_client_error());
    server.stop();
    assert!(server.local_token().is_none());
}
