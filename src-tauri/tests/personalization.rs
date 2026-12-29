//! Saved Python personalizations through the desktop controller and disposable SQLite.
mod common;

use common::{build_harness, make_test_paths, with_initial_settings};
use openwhisper_app_lib::controller::{UiCleanupRuleInput, UiSnippetEntryInput};
use ow_core::{AppSettings, SnippetEntry};
use serde_json::json;

fn rule(instruction: &str) -> UiCleanupRuleInput {
    UiCleanupRuleInput {
        id: None,
        name: instruction.into(),
        enabled: true,
        instruction: instruction.into(),
        source: "user".into(),
    }
}

#[test]
fn rule_dictation_is_cancelable_exclusive_and_separate_from_dictation_history() {
    use openwhisper_app_lib::controller::{RuleProgress, UiAppSettingsPatch};
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: " spell my name Alex ".into(),
        ..Default::default()
    }));
    let canceled = c
        .dictate_cleanup_rule("first".into(), |event| {
            assert!(matches!(event, RuleProgress::Listening { .. }));
            assert!(c.busy_reasons().contains(&"a cleanup rule recording"));
            assert!(c.start_dictation().is_err());
            assert!(c.start_mic_test(None).is_err());
            assert!(c.stop_cleanup_rule("first", true));
            true
        })
        .unwrap();
    assert!(canceled.is_none());
    assert!(c.busy_reasons().is_empty());
    assert!(
        c.dictate_cleanup_rule("lost".into(), |_| false)
            .unwrap()
            .is_none()
    );
    let mut frames = 0;
    let mut transcribing = false;
    let result = c
        .dictate_cleanup_rule("second".into(), |event| {
            match event {
                RuleProgress::Listening { mic, .. } => {
                    assert!(!mic.is_empty());
                    frames += 1;
                    if frames >= 3 {
                        assert!(!c.stop_cleanup_rule("first", true));
                        assert!(c.stop_cleanup_rule("second", false));
                    }
                }
                RuleProgress::Transcribing => transcribing = true,
            }
            true
        })
        .unwrap();
    assert!(transcribing && frames >= 3);
    assert_eq!(result.as_deref(), Some("spell my name Alex"));
    assert!(c.list_cleanup_rules().unwrap().is_empty());
    assert!(c.query_history(Default::default()).unwrap().is_empty());
    assert!(h.keys.actions().is_empty());
    assert!(h.llm.recorded_requests().is_empty());
    assert!(!c.stop_cleanup_rule("second", true));
    c.start_dictation().unwrap();
    assert!(c.dictate_cleanup_rule("busy".into(), |_| false).is_err());
    c.cancel_dictation().unwrap();
}

#[tokio::test]
async fn polishing_is_a_preview_and_only_confirmed_instructions_reach_cleanup() {
    use openwhisper_app_lib::controller::UiAppSettingsPatch;
    let h = build_harness(vec![]);
    let c = &h.controller;
    let settings = c
        .update_settings(UiAppSettingsPatch {
            cleanup_provider: Some("ollama".into()),
            cleanup_enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
    let model = &settings.cleanup_model;
    assert!(
        c.polish_cleanup_rule("private", "old-provider", model)
            .await
            .unwrap()
            .is_none()
    );
    assert!(h.llm.recorded_requests().is_empty());
    h.llm.push_text_reply("Use ISO dates.");
    let suggestion = c
        .polish_cleanup_rule("please always use ISO dates", "ollama", model)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(suggestion, "Use ISO dates.");
    assert!(c.list_cleanup_rules().unwrap().is_empty());
    let prompt = json!(h.llm.recorded_requests()[0].messages).to_string();
    assert!(
        prompt.contains("imperative directive") && prompt.contains("please always use ISO dates")
    );
    let saved = c
        .upsert_cleanup_rule(rule("Use ISO dates for invoices."))
        .unwrap();
    assert!(
        c.polish_cleanup_rule("USE ISO DATES FOR INVOICES.", "ollama", model)
            .await
            .is_err()
    );
    assert_eq!(h.llm.recorded_requests().len(), 1);
    assert!(
        c.upsert_cleanup_rule(rule(" Use ISO dates for invoices. "))
            .is_err()
    );
    h.speech.push_response(Ok(ow_engine::Transcript {
        text: "send me this week's invoice".into(),
        ..Default::default()
    }));
    h.llm.push_text_reply("Please send me this week's invoice.");
    c.start_dictation().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    c.stop_dictation().unwrap();
    let request = json!(h.llm.recorded_requests().last().unwrap().messages).to_string();
    assert!(
        request.contains("Use ISO dates for invoices.") && !request.contains("please always use")
    );
    assert!(
        c.polish_cleanup_rule("unavailable", "ollama", model)
            .await
            .unwrap()
            .is_none()
    );
    assert!(c.delete_cleanup_rule(&saved.id).unwrap());
    let mut stale = rule("Different wording.");
    stale.id = Some(saved.id);
    assert!(c.upsert_cleanup_rule(stale).is_err());
    for i in 1..=50 {
        c.upsert_cleanup_rule(rule(&format!("Rule {i}"))).unwrap();
    }
    assert!(c.upsert_cleanup_rule(rule("One too many.")).is_err());
    assert!(
        c.polish_cleanup_rule("One too many.", "ollama", model)
            .await
            .is_err()
    );
}

#[test]
fn correction_review_survives_restart_and_stale_undo_cannot_delete_kept_words() {
    use openwhisper_app_lib::controller::UiDictionaryEntryInput;

    let mut settings = AppSettings::default();
    settings.personalize.dictation_dictionary = vec![
        json!({"id":"new","term":"Ksenia","learned":true,"new":true,"protected":true,"heard":["accidental"]}),
        json!({"id":"old","term":"Serena","learned":true}),
        json!({"id":"star","term":"Soren","learned":true,"new":true}),
    ];
    let load = |temp| {
        with_initial_settings(
            temp,
            vec![],
            true,
            build_harness(vec![]).audio,
            None,
            settings.clone(),
        )
    };
    let temp = tempfile::tempdir().unwrap();
    drop(ow_db::Database::open(make_test_paths(temp.path()).database_file()).unwrap());
    let h = load(temp);
    let c = &h.controller;
    let words = c.list_dictionary().unwrap();
    assert_eq!(words.iter().filter(|w| w.new).count(), 2);
    assert!(
        words
            .iter()
            .any(|w| w.id == "new" && w.protected && w.phrase == "ksenia")
    );
    assert!(!c.undo_dictionary_correction("old").unwrap());
    assert!(!c.set_dictionary_starred("star", true).unwrap().new);
    assert!(!c.undo_dictionary_correction("star").unwrap());
    assert!(c.undo_dictionary_correction("new").unwrap());
    let repo = c.personalize_repo().dictionary();
    let again = repo.learn_spelling("Ksenia", false).unwrap().unwrap();
    assert!(
        repo.learn_spelling("Ksenia", true)
            .unwrap()
            .unwrap()
            .protected
    );
    assert!(!c.undo_dictionary_correction("new").unwrap());
    let edit = repo.learn_spelling("Nils", false).unwrap().unwrap();
    c.upsert_dictionary_entry(UiDictionaryEntryInput {
        id: Some(edit.id.clone()),
        replacement: "Niels".into(),
        phrase: "Nils".into(),
        case_sensitive: false,
        notes: None,
    })
    .unwrap();
    assert!(!c.undo_dictionary_correction(&edit.id).unwrap());
    drop(repo);
    let common::TestHarness {
        _temp: temp,
        controller,
        ..
    } = h;
    drop(controller);
    let restart = load(temp);
    let c = &restart.controller;
    let words = c.list_dictionary().unwrap();
    assert_eq!(words.len(), 4);
    assert!(
        words
            .iter()
            .any(|w| w.id == again.id && w.new && w.protected)
    );
    assert!(
        words
            .iter()
            .any(|w| w.id == edit.id && !w.learned && !w.new)
    );
    assert_eq!(c.keep_dictionary_corrections().unwrap(), 1);
    assert_eq!(c.keep_dictionary_corrections().unwrap(), 0);
    assert!(!c.undo_dictionary_correction(&again.id).unwrap());
    assert!(c.list_dictionary().unwrap().iter().all(|w| !w.new));
}

#[test]
fn alias_merges_preserve_priority_and_the_star_decides_shared_sounds() {
    use openwhisper_app_lib::controller::UiDictionaryEntryInput;
    let h = build_harness(vec![]);
    let c = &h.controller;
    let add = |term: &str, phrase: &str| {
        c.upsert_dictionary_entry(UiDictionaryEntryInput {
            id: None,
            replacement: term.into(),
            phrase: phrase.into(),
            case_sensitive: false,
            notes: None,
        })
        .unwrap()
    };
    let one = add("Ksenia", "sen ya");
    let two = add("Xenia", "sen ya");
    c.set_dictionary_starred(&one.id, true).unwrap();
    let merged = add("Ksenia", "ksen ya");
    assert_eq!(one.id, merged.id);
    assert_eq!(merged.phrase, "sen ya, ksen ya");
    assert!(merged.starred);
    assert_eq!(c.list_dictionary().unwrap().len(), 2);
    let dictate = || {
        h.speech.push_response(Ok(ow_engine::Transcript {
            text: "Hello sen ya".into(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        c.stop_dictation().unwrap().entry.unwrap().text
    };
    assert_eq!(dictate(), "Hello Ksenia");
    c.set_dictionary_starred(&one.id, false).unwrap();
    c.set_dictionary_starred(&two.id, true).unwrap();
    assert_eq!(dictate(), "Hello Xenia");
}

#[test]
fn spelling_move_is_lossless_and_does_not_resurrect_imported_rules() {
    let mut settings = AppSettings::default();
    settings.personalize.transcript_cleanup_rules = vec![
        json!(r#"Spell "open wisp" as "OpenWhisper"."#),
        json!(r#"Always spell my full name as "Alex Rivera" exactly as written."#),
        json!(r#"Spell "openwhisper" as "OpenWhisper"."#),
        json!(r#"Spell "wrong" as "Full" only in email."#),
        json!(r#"Spell "six" as "Full"."#),
        json!("Keep my titles short."),
        json!("Keep my titles short."),
        json!({"instruction":"untrusted data"}),
    ];
    settings.personalize.dictation_dictionary = vec![
        json!({"id":"ow","term":"OpenWhisper","heard":["oh double u"],"starred":true}),
        json!({"id":"full","term":"Full","heard":["one","two","three","four","five"]}),
    ];
    let load = |temp| {
        with_initial_settings(
            temp,
            vec![],
            true,
            build_harness(vec![]).audio,
            None,
            settings.clone(),
        )
    };
    let temp = tempfile::tempdir().unwrap();
    drop(ow_db::Database::open(make_test_paths(temp.path()).database_file()).unwrap());
    let h = load(temp);
    let c = &h.controller;
    assert_eq!(c.list_cleanup_rules().unwrap().len(), 6);
    assert_eq!(c.dictionary_spelling_rules(false).unwrap(), 2);
    assert_eq!(c.list_cleanup_rules().unwrap().len(), 6);
    assert_eq!(c.dictionary_spelling_rules(true).unwrap(), 2);
    assert_eq!(c.dictionary_spelling_rules(true).unwrap(), 0);
    let words = c.list_dictionary().unwrap();
    assert_eq!(words.len(), 3);
    assert!(
        words
            .iter()
            .any(|w| w.id == "ow" && w.starred && w.phrase == "oh double u, open wisp")
    );
    assert!(words.iter().any(|w| w.replacement == "Alex Rivera"));
    let kept = c.list_cleanup_rules().unwrap();
    assert_eq!(kept.len(), 4);
    assert!(kept.iter().any(|r| r.instruction.contains("six")));
    let last = kept
        .iter()
        .find(|r| r.instruction.contains("my titles"))
        .unwrap();
    c.upsert_cleanup_rule(UiCleanupRuleInput {
        id: Some(last.id.clone()),
        name: last.name.clone(),
        source: "user".into(),
        enabled: true,
        instruction: "Keep my titles in sentence case.".into(),
    })
    .unwrap();
    let common::TestHarness {
        _temp: temp,
        controller,
        ..
    } = h;
    drop(controller);
    let restart = load(temp);
    let rows = restart.controller.list_cleanup_rules().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .any(|r| r.id == last.id && r.instruction.contains("sentence case"))
    );
    assert_eq!(restart.controller.list_dictionary().unwrap().len(), 3);
}

#[test]
fn snippet_hints_count_plain_text_and_match_the_saved_trigger() {
    let h = build_harness(vec![]);
    let save = |trigger: &str| {
        h.controller.upsert_snippet_entry(UiSnippetEntryInput {
            id: None,
            trigger: trigger.into(),
            expansion: "**Alex**".into(),
            category: "General".into(),
            enabled: true,
            formatted: true,
            allow_clipboard: false,
        })
    };
    let original = save("my email").unwrap();
    let mut draft = SnippetEntry {
        id: String::new(),
        trigger: "my EMAIL!".into(),
        text: "**Alex**".into(),
        formatted: true,
    };
    let hints = h.controller.snippet_hints(&draft).unwrap();
    assert!(hints.duplicate && !hints.note.is_empty());
    assert_eq!(hints.characters, 4);
    assert!(save("my email!").is_err());
    assert!(save("[[S1]]").is_err());
    draft.id = original.id;
    assert!(!h.controller.snippet_hints(&draft).unwrap().duplicate);
    draft.id.clear();
    draft.trigger = "use my email".into();
    assert!(
        h.controller
            .snippet_hints(&draft)
            .unwrap()
            .note
            .contains("my email")
    );
}
