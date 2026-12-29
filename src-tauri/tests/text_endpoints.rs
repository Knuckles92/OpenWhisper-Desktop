//! Desktop profile, selection and key isolation with temporary settings and injected fakes.
#[allow(dead_code)]
mod common;

use common::{make_harness, with_initial_settings};
use openwhisper_app_lib::bootstrap::load_settings_resilient;
use openwhisper_app_lib::controller::UiAppSettingsPatch;
use ow_ai::llm::endpoints::TextEndpointEdit;
use ow_ai::llm::profiles::LlmProtocol;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_and_saved_reports_keep_the_approved_address_after_an_edit_or_deletion() {
    use ow_meeting::consent::{
        ConsentDecision, ConsentPurpose, MeetingConsentGrant, saved_destination,
    };
    let h = make_harness(vec![ConsentDecision::Approved; 2], true);
    let c = &h.controller;
    let mut edit = endpoint();
    let id = c.save_text_endpoint(edit.clone()).unwrap().id;
    edit.id = Some(id.clone());
    c.set_api_key(&id, "test-lab-key-value").unwrap();
    c.update_settings(UiAppSettingsPatch {
        meeting_llm_provider: Some(id.clone()),
        meeting_llm_model: Some("lab-model".into()),
        ..Default::default()
    })
    .unwrap();
    c.patch_core_settings(
        json!({"meeting_end_report": false, "meeting_end_polish":false})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    let dest = c.configured_meeting_insights_destination();
    assert!(dest.display_name.contains("https://lab.invalid/v1"));
    let session = c
        .start_meeting_with_options("Review".into(), true, false)
        .await
        .unwrap()
        .id;
    let grant = MeetingConsentGrant {
        meeting_id: session.clone(),
        purpose: ConsentPurpose::StartLiveInsights,
        route_key: dest.route_key(),
    };
    assert!(grant.authorizes(&session, &dest));
    let factory = c.build_meeting_core_factory().unwrap();
    for field in ["url", "variable", "protocol"] {
        let mut update = edit.clone();
        match field {
            "url" => update.base_url = "https://other.invalid/v1".into(),
            "variable" => update.api_key_env = "TEST_OTHER_LAB_KEY".into(),
            _ => update.protocol = LlmProtocol::Chat,
        }
        c.save_text_endpoint(update).unwrap();
        let replacement = c.configured_meeting_insights_destination();
        assert!(!grant.authorizes(&session, &replacement));
        assert!(factory(&replacement).is_err());
        assert!(factory(&dest).is_ok());
    }
    c.stop_meeting(&session).await.unwrap();
    c.update_settings(UiAppSettingsPatch {
        meeting_llm_provider: Some("openai".into()),
        meeting_llm_model: Some("new".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(c.delete_text_endpoint(&id).unwrap());
    let mut row = c.meetings_repo().get(&session).unwrap().unwrap();
    assert!(
        !row.metadata_json
            .as_deref()
            .unwrap()
            .contains("test-lab-key-value")
    );
    let loaded = saved_destination(&c.core_settings_snapshot(), &row).unwrap();
    assert_eq!(loaded, dest);
    h.llm.push_text_reply("# Decisions\n\nShip on Friday.");
    let report = c
        .generate_meeting_report(&session, "Decisions?".into())
        .await
        .unwrap();
    assert_eq!(report.title, "Decisions");
    let approvals = h.consent_gate.insights_requests();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[1].purpose, ConsentPurpose::CustomReport);
    assert_eq!(approvals[1].destination, dest);
    row.metadata_json = Some(json!({"agent_endpoint_json":{"profile_id":"custom_different","kind":"custom","base_url":"https://other.invalid"}}).to_string());
    assert!(saved_destination(&c.core_settings_snapshot(), &row).is_none());
    c.meetings_repo()
        .set_note_taker(&session, "codex", "model")
        .unwrap();
    let switched = c.meetings_repo().get(&session).unwrap().unwrap();
    assert!(
        !switched
            .metadata_json
            .unwrap_or_default()
            .contains("agent_endpoint_json")
    );
}

#[tokio::test]
async fn opencode_key_status_is_managed_independently_for_go_and_zen() {
    let h = make_harness(vec![], false);
    let c = &h.controller;
    for id in ["opencode_go", "opencode_zen"] {
        assert!(c.cleanup_providers().contains_key(id));
        assert!(c.set_api_key(id, "scripted-opencode-key").unwrap().ok);
        assert!(c.verify_api_key(id, None).await.valid);
    }
    let stored = |id: &str| {
        c.list_api_key_status()
            .iter()
            .any(|status| status.provider == id && status.source == "keyring")
    };
    assert!(stored("opencode_go") && stored("opencode_zen"));
    assert!(c.delete_api_key("opencode_go").unwrap().ok);
    assert!(!stored("opencode_go") && stored("opencode_zen"));
    assert!(c.delete_api_key("opencode_zen").unwrap().ok);
    assert!(!stored("opencode_zen"));
}

#[test]
fn unsupported_model_routes_cannot_replace_the_selected_profiles_or_memory() {
    let h = make_harness(vec![], true);
    let c = &h.controller;
    let save = |model: &str| {
        c.update_settings(UiAppSettingsPatch {
            meeting_llm_provider: Some("opencode_go".into()),
            meeting_llm_model: Some(model.into()),
            ..Default::default()
        })
    };
    let before = save("glm-5.2").unwrap();
    assert_eq!(before.meeting_model_memory["opencode_go"], "glm-5.2");
    for model in ["", "unreviewed"] {
        assert!(save(model).is_err());
        assert!(
            c.apply_cleanup_runner("opencode_go".into(), model.into(), None, false)
                .is_err()
        );
        let after = c.get_settings();
        assert_eq!(after.meeting_llm_model, "glm-5.2");
        assert_eq!(after.meeting_model_memory, before.meeting_model_memory);
        assert_eq!(after.cleanup_provider, before.cleanup_provider);
        assert_eq!(after.cleanup_model_memory, before.cleanup_model_memory);
    }
}

fn endpoint() -> TextEndpointEdit {
    serde_json::from_value(json!({
        "name": "Private lab",
        "baseUrl": "https://lab.invalid/v1/",
        "apiKeyEnv": "TEST_LAB_CUSTOM_API_KEY",
        "protocol": "responses"
    }))
    .unwrap()
}

#[tokio::test]
async fn picker_saves_both_server_types_and_guards_active_endpoints_after_restart() {
    let h = make_harness(vec![], true);
    let c = &h.controller;
    assert_eq!(c.list_text_endpoints().len(), 5);
    let saved = c.save_text_endpoint(endpoint()).unwrap();
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        json!({
            "id": saved.id, "name": "Private lab", "baseUrl": "https://lab.invalid/v1",
            "apiKeyEnv": "TEST_LAB_CUSTOM_API_KEY", "protocol": "responses", "builtin": false, "inUse": false,
        })
    );
    let id = saved.id;
    let mut edit = endpoint();
    edit.id = Some(id.clone());
    edit.name = "Renamed lab".into();
    edit.protocol = LlmProtocol::Chat;
    assert_eq!(c.save_text_endpoint(edit).unwrap().id, id);
    let preset = c
        .save_text_endpoint(TextEndpointEdit {
            id: Some("ollama".into()),
            name: "Ollama".into(),
            base_url: "http://localhost:3333".into(),
            api_key_env: String::new(),
            protocol: LlmProtocol::Chat,
        })
        .unwrap();
    assert_eq!(preset.base_url, "http://localhost:3333/v1");
    assert!(c.delete_text_endpoint("ollama").is_err());
    c.apply_cleanup_runner(id.clone(), "test".into(), None, false)
        .unwrap();
    assert!(c.delete_text_endpoint(&id).is_err());
    let path = c.paths().settings_file();
    drop(h.controller);
    let mut warnings = vec![];
    let settings = load_settings_resilient(&path, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    let h = with_initial_settings(h._temp, vec![], true, h.audio, None, settings);
    let c = &h.controller;
    assert_eq!(c.cleanup_providers()[&id], "Renamed lab");
    assert!(
        c.list_text_endpoints()
            .iter()
            .any(|p| p.id == id && p.in_use && p.protocol == LlmProtocol::Chat)
    );
    h.llm.set_local_server(Some("ollama".into()));
    assert_eq!(
        c.detect_local_text_servers().await.unwrap()["ollama"],
        "http://localhost:3333/v1"
    );
    c.apply_cleanup_runner("ollama".into(), "local".into(), None, false)
        .unwrap();
    c.update_settings(UiAppSettingsPatch {
        meeting_llm_provider: Some(id.clone()),
        meeting_llm_model: Some("summary".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(c.delete_text_endpoint(&id).is_err());
    c.update_settings(UiAppSettingsPatch {
        meeting_llm_provider: Some("openai".into()),
        meeting_llm_model: Some("other".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(c.delete_text_endpoint(&id).unwrap());
    assert!(!c.delete_text_endpoint(&id).unwrap());
    assert!(!c.cleanup_providers().contains_key(&id));
}

#[tokio::test]
async fn os_credentials_stay_bound_to_the_saved_server() {
    let h = make_harness(vec![], true);
    let c = &h.controller;
    h.llm.set_models(vec!["lab-model".into()]);
    c.set_api_key("openai", "fake-openai-value").unwrap();
    let mut edit = endpoint();
    edit.api_key_env = "OPENAI_API_KEY".into();
    let first = c.save_text_endpoint(edit.clone()).unwrap();
    let second = c.save_text_endpoint(edit.clone()).unwrap();
    let id = first.id;
    assert!(c.cleanup_models(&id, "newest").await.is_err());
    assert!(!c.verify_api_key("unknown", None).await.valid);
    assert!(
        !c.verify_api_key("openai", Some(first.base_url.clone()))
            .await
            .valid
    );
    assert!(c.set_api_key(&id, "fake-lab-value").unwrap().ok);
    assert!(
        c.list_api_key_status()
            .iter()
            .any(|status| status.provider == id && status.source == "keyring")
    );
    assert!(c.verify_api_key(&id, None).await.valid);
    assert!(
        !c.verify_api_key(&id, Some("https://wrong.invalid/v1".into()))
            .await
            .valid
    );
    assert_eq!(
        c.cleanup_models(&id, "newest").await.unwrap(),
        ["lab-model"]
    );
    assert!(c.cleanup_models(&second.id, "newest").await.is_err());
    edit.id = Some(id.clone());
    edit.name = "Label changed".into();
    c.save_text_endpoint(edit.clone()).unwrap();
    assert!(c.verify_api_key(&id, None).await.valid);
    edit.base_url = "https://other.invalid/v1".into();
    c.save_text_endpoint(edit.clone()).unwrap();
    assert!(!c.verify_api_key(&id, None).await.valid);
    assert!(c.set_api_key(&id, "fake-lab-value-2").unwrap().ok);
    edit.api_key_env = "MY_LAB_VALUE_TEST_KEY".into();
    c.save_text_endpoint(edit.clone()).unwrap();
    assert!(!c.verify_api_key(&id, None).await.valid);
    assert!(c.set_api_key(&id, "fake-lab-value-3").unwrap().ok);
    edit.protocol = LlmProtocol::Chat;
    c.save_text_endpoint(edit).unwrap();
    assert!(!c.verify_api_key(&id, None).await.valid);
    assert!(c.set_api_key(&id, "fake-lab-value-4").unwrap().ok);
    assert!(c.delete_api_key(&id).unwrap().ok);
    assert!(!c.verify_api_key(&id, None).await.valid);
    assert!(c.verify_api_key("openai", None).await.valid);
    let disk = std::fs::read_to_string(c.paths().settings_file()).unwrap();
    assert!(!disk.contains("fake-lab-value") && !disk.contains("fake-openai-value"));
}
