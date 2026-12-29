//! Text model selection against the in-memory key store and text provider.
#[allow(dead_code)]
mod common;

use common::build_harness;
use openwhisper_app_lib::controller::UiAppSettingsPatch;

#[tokio::test]
async fn cleanup_picker_uses_known_profiles_and_remembers_approved_destinations() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    assert!(c.cleanup_providers().contains_key("ollama"));
    assert!(
        c.cleanup_models("https://example.invalid", "newest")
            .await
            .is_err()
    );
    c.set_api_key("openrouter", "fake-key").unwrap();
    h.llm
        .set_models(vec!["ranked-first".into(), "another".into()]);
    assert_eq!(
        c.cleanup_models("openrouter", "newest").await.unwrap(),
        ["ranked-first", "another"]
    );
    let changed = c
        .update_settings(UiAppSettingsPatch {
            cleanup_model_sort: Some("newest".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(changed.cleanup_model_sort, "newest");
    let denied = c
        .apply_cleanup_runner(
            "installed-agent".into(),
            "first".into(),
            Some("codex".into()),
            false,
        )
        .unwrap();
    assert!(!denied.applied);
    assert!(denied.settings.cleanup_installed_agent_id.is_none());
    assert!(
        c.apply_cleanup_runner("installed-agent".into(), "first".into(), None, true)
            .is_err()
    );
    c.apply_cleanup_runner("ollama".into(), "local".into(), None, false)
        .unwrap();
    let approved = c
        .apply_cleanup_runner(
            "installed-agent".into(),
            "first".into(),
            Some("codex".into()),
            true,
        )
        .unwrap();
    assert!(approved.applied);
    assert_eq!(
        approved.settings.cleanup_installed_agent_id.as_deref(),
        Some("codex")
    );
    assert_eq!(approved.settings.cleanup_endpoint_provider, "ollama");
    assert_eq!(approved.settings.cleanup_model_memory["ollama"], "local");
    assert_eq!(approved.settings.cleanup_model_memory["codex"], "first");
}
