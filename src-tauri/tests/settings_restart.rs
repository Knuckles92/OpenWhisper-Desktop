//! Reopen a disk profile with the desktop's loader and fresh fake services.
//! No Tauri window, microphone, system credentials, network connection or installed model.
#[allow(dead_code)]
mod common;

use common::{TestHarness, make_harness, with_initial_settings};
use openwhisper_app_lib::bootstrap::load_settings_resilient;
use ow_db::BackupFrequency;
use ow_remote::host_folders::HostFolderChange;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn restart(h: TestHarness) -> TestHarness {
    let path = h.controller.paths().settings_file();
    drop(h.controller);
    let mut warnings = Vec::new();
    let settings = load_settings_resilient(&path, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    with_initial_settings(h._temp, vec![], true, h.audio, None, settings)
}

// Exercise the same camelCase patch and snake_case core paths as the pages.
fn edit(h: &TestHarness, patch: Value) {
    h.controller
        .update_settings(serde_json::from_value(patch).unwrap())
        .unwrap();
}

fn core(h: &TestHarness, patch: &Value) {
    h.controller
        .patch_core_settings(patch.as_object().unwrap())
        .unwrap();
}

fn check_core(h: &TestHarness, expected: &Value) {
    let values = h.controller.get_core_settings();
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(values.get(key), Some(value), "restart lost {key}");
    }
}

#[test]
fn remote_engine_reopens_grants_port_and_storage_and_keeps_revocations() {
    let h = make_harness(vec![], true);
    let folder = tempfile::tempdir().unwrap();
    let host = json!({
        "remote_host_port": 47919,
        "remote_host_tailscale_trust": true,
        "remote_host_agent_ask": true,
        "remote_host_fast_judgments": true,
        "remote_host_hide_stats_names": true,
        "remote_host_keep_records": true,
        "remote_host_meeting_ai": true,
        "remote_host_model_management": true,
        "remote_host_text_cleanup": true,
        "remote_host_walkthrough_writeup": true,
        "remote_host_max_storage_gb": 45,
        "remote_host_max_client_storage_gb": 15,
    });
    core(&h, &host);
    let main = h
        .controller
        .set_host_folder(HostFolderChange {
            device_id: None,
            path: folder.path().display().to_string(),
            move_existing: false,
        })
        .unwrap()
        .main;
    assert!(!main.is_empty());
    // Save the display fields used after an invite without pairing or starting a server.
    edit(
        &h,
        json!({"remotePairedHost":"Lab", "remoteHostAddress":"192.0.2.1:47920"}),
    );
    let h = restart(h);
    check_core(&h, &host);
    let status = h.controller.get_remote_status();
    assert_eq!(status.host_bind_port, 47919);
    assert_eq!(status.paired_host_name.as_deref(), Some("Lab"));
    assert_eq!(
        status.paired_host_address.as_deref(),
        Some("192.0.2.1:47920")
    );
    assert!(!status.connected && !status.host_mode_enabled);
    assert_eq!(h.controller.host_folders().main, main);

    let mut off = host;
    for (name, value) in off.as_object_mut().unwrap() {
        if value.is_boolean() {
            *value = json!(false);
        } else if name != "remote_host_port" {
            *value = json!(0);
        }
    }
    core(&h, &off);
    h.controller
        .set_host_folder(HostFolderChange {
            device_id: None,
            path: String::new(),
            move_existing: false,
        })
        .unwrap();
    h.controller.forget_remote_host().unwrap();
    // An unrelated page's next edit must retain revocations, including the default-on trust switch.
    edit(&h, json!({"hfAccessPolicy":"offline"}));
    let h = restart(h);
    check_core(&h, &off);
    let ui = h.controller.get_settings();
    assert!(ui.remote_paired_host.is_none() && ui.remote_host_address.is_empty());
    assert!(h.controller.host_folders().main.is_empty());
    assert!(
        h.controller
            .core_settings_snapshot()
            .remote
            .remote_engine_client
            .is_none()
    );
}

#[test]
fn downloads_restores_custom_speech_choice_then_forgets_it_and_preserves_all_hf_policies() {
    let h = make_harness(vec![], true);
    let file = h._temp.path().join("local-model.gguf");
    let mut header = b"GGUF".to_vec();
    header.extend(3u32.to_le_bytes());
    header.extend(1u64.to_le_bytes());
    header.extend(0u64.to_le_bytes());
    fs::write(&file, &header).unwrap();
    let key = h
        .controller
        .register_custom_speech_model(ow_core::custom_speech::CustomSpeechModel {
            backend: "parakeet".into(),
            path: file.display().to_string(),
            multilingual: Some(false),
            ..Default::default()
        })
        .unwrap();
    edit(
        &h,
        json!({"selectedBackend":"parakeet", "selectedModelId":key, "hfAccessPolicy":"offline"}),
    );
    let h = restart(h);
    let ui = h.controller.get_settings();
    assert_eq!(ui.selected_backend, "parakeet");
    assert_eq!(ui.selected_model_id, key);
    assert_eq!(ui.hf_access_policy, "offline");
    assert!(h.controller.list_speech_models().iter().any(|m| m.id == key
        && m.active
        && m.installed
        && m.storage_bytes == Some(header.len() as u64)));
    assert_eq!(
        ow_engine::model_files::folder(
            &h.controller.paths().models_dir,
            &h.controller.core_settings_snapshot(),
            Some(&key),
        )
        .unwrap(),
        file.parent().unwrap(),
    );

    edit(
        &h,
        json!({"selectedBackend":"parakeet", "selectedModelId":"parakeet-v3", "hfAccessPolicy":"always"}),
    );
    h.controller.forget_custom_speech_model(&key).unwrap();
    let h = restart(h);
    assert_eq!(h.controller.get_settings().selected_model_id, "parakeet-v3");
    assert_eq!(h.controller.get_settings().hf_access_policy, "always");
    assert!(
        !h.controller
            .list_speech_models()
            .iter()
            .any(|m| m.id == key)
    );
    assert_eq!(fs::read(file).unwrap(), header);
    edit(&h, json!({"hfAccessPolicy":"ask"}));
    let h = restart(h);
    assert_eq!(h.controller.get_settings().hf_access_policy, "ask");
}

#[test]
fn backup_restores_its_private_schedule_then_keeps_off_and_an_empty_destination() {
    let h = make_harness(vec![], true);
    let dest = tempfile::tempdir().unwrap();
    let saved = h
        .controller
        .set_backup_schedule(BackupFrequency::Weekly, 11, dest.path().to_owned())
        .unwrap();
    edit(&h, json!({"cleanupEnabled":true}));
    let h = restart(h);
    assert!(
        h.controller
            .paths()
            .data_dir
            .join(ow_db::PREFERENCES_FILE)
            .is_file()
    );
    let status = h.controller.backup_status().unwrap();
    assert_eq!(status.frequency, BackupFrequency::Weekly);
    assert_eq!(status.retention_count, 11);
    assert_eq!(status.destination, saved.destination);
    assert!(status.next_backup_at.is_some());

    h.controller
        .set_backup_schedule(BackupFrequency::Off, 8, status.destination)
        .unwrap();
    let h = restart(h);
    let status = h.controller.backup_status().unwrap();
    assert_eq!(status.frequency, BackupFrequency::Off);
    assert_eq!(status.destination, saved.destination);
    assert_eq!(status.retention_count, 8);
    assert!(status.next_backup_at.is_none());
    h.controller
        .set_backup_schedule(BackupFrequency::Off, 8, PathBuf::new())
        .unwrap();
    let h = restart(h);
    assert!(
        h.controller
            .backup_status()
            .unwrap()
            .destination
            .as_os_str()
            .is_empty()
    );
    assert!(h.controller.get_settings().cleanup_enabled);
}

#[test]
fn cleanup_restores_agent_model_memory_prompt_and_explicitly_cleared_fields() {
    let h = make_harness(vec![], true);
    let apply = |h: &TestHarness, provider: &str, model: &str, agent: Option<&str>| {
        let result = h
            .controller
            .apply_cleanup_runner(
                provider.into(),
                model.into(),
                agent.map(str::to_owned),
                true,
            )
            .unwrap();
        assert!(result.applied);
        edit(
            h,
            json!({"cleanupProvider":result.settings.cleanup_provider, "cleanupModel":result.settings.cleanup_model}),
        );
    };
    apply(&h, "openrouter", "saved/endpoint", None);
    edit(
        &h,
        json!({"cleanupEnabled":true, "cleanupLevel":"high", "cleanupModelSort":"newest"}),
    );
    edit(&h, json!({"cleanupCustomPrompt":"  Keep quoted names.  "}));
    core(&h, &json!({"transcript_cleanup_reasoning":"high"}));
    apply(&h, "installed-agent", "agent-choice", Some("codex"));
    let h = restart(h);
    let ui = h.controller.get_settings();
    assert!(ui.cleanup_enabled);
    assert_eq!(ui.cleanup_model_sort, "newest");
    assert_eq!(ui.cleanup_level, "custom");
    assert_eq!(ui.cleanup_preset, "high");
    assert_eq!(ui.cleanup_custom_prompt, "Keep quoted names.");
    assert_eq!(ui.cleanup_installed_agent_id.as_deref(), Some("codex"));
    assert_eq!(ui.cleanup_model, "agent-choice");
    assert_eq!(ui.cleanup_endpoint_provider, "openrouter");
    assert_eq!(ui.cleanup_model_memory["openrouter"], "saved/endpoint");
    assert_eq!(ui.cleanup_model_memory["codex"], "agent-choice");
    check_core(&h, &json!({"transcript_cleanup_reasoning":"high"}));

    apply(&h, "local-llm", "", None);
    edit(
        &h,
        json!({"cleanupEnabled":false, "cleanupLevel":"light", "cleanupCustomPrompt":""}),
    );
    core(&h, &json!({"transcript_cleanup_reasoning":"off"}));
    let h = restart(h);
    let ui = h.controller.get_settings();
    assert!(!ui.cleanup_enabled && !ui.cleanup_agent_offer_pending);
    assert_eq!(ui.cleanup_level, "light");
    assert!(ui.cleanup_custom_prompt.is_empty() && ui.cleanup_model.is_empty());
    assert_eq!(ui.cleanup_provider, "local-llm");
    assert!(ui.cleanup_installed_agent_id.is_none());
    assert_eq!(ui.cleanup_model_memory["codex"], "agent-choice");
    check_core(&h, &json!({"transcript_cleanup_reasoning":"off"}));
    assert_eq!(
        h.controller.core_settings_snapshot().extra["cleanup_installed_agent_approved"],
        false
    );
}

#[test]
fn failed_forget_keeps_the_saved_host_and_credential_until_the_user_retries() {
    let h = make_harness(vec![], true);
    edit(
        &h,
        json!({"remotePairedHost":"Lab", "remoteHostAddress":"192.0.2.1:47920"}),
    );
    let path = h.controller.paths().settings_file();
    let saved = path.with_extension("previous");
    let credentials = h.controller.credential_store();
    let service = ow_core::AppIdentity::openwhisper().credential_service;
    let slot = ow_remote::pairing::profile_credential(h.controller.paths());
    credentials.set(service, &slot, "memory-only").unwrap();
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(h.controller.forget_remote_host().is_err());
    fs::remove_dir(&path).unwrap();
    fs::rename(saved, &path).unwrap();
    assert!(credentials.has(service, &slot).unwrap());
    assert_eq!(
        h.controller.get_settings().remote_paired_host.as_deref(),
        Some("Lab")
    );
    h.controller.forget_remote_host().unwrap();
    assert!(!credentials.has(service, &slot).unwrap());
    let h = restart(h);
    assert!(h.controller.get_settings().remote_paired_host.is_none());
}

#[test]
fn failed_runner_save_cannot_leak_agent_approval_into_the_next_successful_save() {
    let h = make_harness(vec![], true);
    let path = h.controller.paths().settings_file();
    fs::create_dir(&path).unwrap();
    let previous = h.controller.get_settings();
    assert!(
        h.controller
            .apply_cleanup_runner(
                "installed-agent".into(),
                "not-saved".into(),
                Some("codex".into()),
                true
            )
            .is_err()
    );
    fs::remove_dir(path).unwrap();
    edit(&h, json!({"hfAccessPolicy":"offline"}));
    let h = restart(h);
    let ui = h.controller.get_settings();
    assert_eq!(ui.cleanup_provider, previous.cleanup_provider);
    assert_eq!(ui.cleanup_model, previous.cleanup_model);
    assert!(ui.cleanup_installed_agent_id.is_none());
    assert_ne!(
        h.controller
            .core_settings_snapshot()
            .extra
            .get("cleanup_installed_agent_approved"),
        Some(&json!(true))
    );
}
