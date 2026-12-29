//! Route by voice, cleanup profiles and the settings pages that write schema keys.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::controller::{AutomationActionInput, UiHistoryQuery};
use ow_ai::judge::FakeJudge;
use ow_ai::text::profiles::CleanupProfile;
use ow_engine::Transcript;
use ow_platform::focus::FocusSnapshot;
use serde_json::{Value, json};

fn patch(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn add_action(h: &TestHarness, name: &str) -> String {
    h.controller
        .upsert_automation_action(AutomationActionInput {
            id: None,
            name: name.to_owned(),
            kind: "copy".to_owned(),
            target: "clipboard".to_owned(),
            voice_trigger: name.to_lowercase(),
            hotkey: None,
            require_confirmation: false,
            enabled: true,
        })
        .expect("add action")
        .id
}

/// Record `words` with Route by voice, answering the judge's consent prompt.
fn route(h: &TestHarness, words: &str, approve: bool) -> bool {
    route_recording(h, words, approve, true)
}

fn route_recording(h: &TestHarness, words: &str, approve: bool, shortcut: bool) -> bool {
    h.speech.push_response(Ok(Transcript {
        text: words.to_owned(),
        ..Default::default()
    }));
    if shortcut {
        h.controller
            .start_route_by_voice_dictation()
            .expect("start routing");
    } else {
        h.controller.start_dictation().expect("start dictation");
    }
    std::thread::sleep(Duration::from_millis(60));
    std::thread::scope(|scope| {
        let stop = scope.spawn(|| h.controller.stop_dictation().expect("stop routing"));
        let mut answered = std::collections::HashSet::new();
        while !stop.is_finished() {
            for (name, payload) in h.emitter.events() {
                let id = payload["requestId"].as_str().unwrap_or_default().to_owned();
                if name == "consent:request" && answered.insert(id.clone()) {
                    let _ = h.controller.respond_consent(&id, approve);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.join().expect("stop thread").entry.is_some()
    })
}

fn configure_routing(h: &TestHarness) {
    h.controller
        .update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
            route_by_voice_hotkey: Some("ctrl+shift+f9".into()),
            ..Default::default()
        })
        .unwrap();
    h.controller
        .patch_core_settings(&patch(json!({
            "voice_routing_enabled": true, "typesafe_enabled": true
        })))
        .unwrap();
}

fn routing_harness(choice: &str) -> TestHarness {
    let h = build_harness(vec![]);
    configure_routing(&h);
    let judge = FakeJudge::new("test", true);
    judge.push_answer(Some(
        json!({"route": {"choice": choice, "confidence": 0.9}}),
    ));
    h.controller.set_voice_route_judge(Some(Arc::new(judge)));
    h
}

fn saved_words(h: &TestHarness) -> Vec<String> {
    h.controller
        .query_history(UiHistoryQuery::default())
        .expect("history")
        .into_iter()
        .map(|row| row.text)
        .collect()
}

#[test]
fn plain_dictation_needs_local_opt_in_a_leading_action_name_and_fresh_approval() {
    let h = build_harness(vec![]);
    let action = add_action(&h, "Journal");
    configure_routing(&h);
    let judge = Arc::new(FakeJudge::new("test", true));
    judge.push_answer(Some(json!({"route":{"choice":action,"confidence":0.97}})));
    h.controller.set_voice_route_judge(Some(judge.clone()));
    let prompts = || {
        h.emitter
            .events()
            .into_iter()
            .filter(|(event, payload)| {
                event == "consent:request" && payload["kind"] == "action_route"
            })
            .map(|(_, payload)| payload)
            .collect::<Vec<_>>()
    };

    assert!(route_recording(&h, "Journal, save this.", false, false));
    assert!(prompts().is_empty());
    h.controller
        .patch_core_settings(&patch(json!({"voice_routing_confirm_on_dictation":true})))
        .unwrap();
    assert!(route_recording(&h, "The page is blue.", false, false));
    assert!(prompts().is_empty(), "unmatched speech stays local");
    assert!(!route_recording(&h, "Journal, cancel this.", false, false));
    assert_eq!(prompts().len(), 1);
    assert!(judge.recorded_calls().is_empty());
    assert!(route_recording(&h, "Journal, keep this.", true, false));
    let usage = h.controller.get_usage().unwrap();
    let sent = usage.periods[0]
        .features
        .iter()
        .find(|f| f.key == "actions")
        .unwrap();
    assert_eq!(
        (sent.count, sent.top.clone()),
        (1, vec![("Journal".to_owned(), 1)])
    );
    assert_eq!(usage.periods[0].dictations, 2);
    assert_eq!(prompts().len(), 2);
    assert!(
        prompts()[1]["detail"]
            .as_str()
            .unwrap()
            .contains("keep this")
    );
    assert!(!prompts()[1]["destination"].as_str().unwrap().is_empty());
    assert_eq!(judge.recorded_calls().len(), 1);
    assert_eq!(
        h.keys.actions().len(),
        2,
        "only the two ordinary dictations paste"
    );
    h.controller
        .patch_core_settings(&patch(json!({"voice_routing_confirm_on_dictation":false})))
        .unwrap();
    assert!(route_recording(&h, "Journal, normal speech.", false, false));
    assert_eq!(prompts().len(), 2);
    assert_eq!(judge.recorded_calls().len(), 1);
}

#[test]
fn unmatched_words_are_pasted_and_never_sent_to_the_first_action() {
    let h = routing_harness("none");
    add_action(&h, "Todo");
    assert!(route(&h, "The build is green today.", true));
    assert_eq!(saved_words(&h), ["The build is green today."]);
    assert_eq!(h.keys.actions().len(), 1, "unrouted words are pasted");
}

#[test]
fn a_routed_action_gets_the_words_instead_of_the_focused_app() {
    let h = build_harness(vec![]);
    add_action(&h, "Todo");
    let second = add_action(&h, "Journal");
    configure_routing(&h);
    let judge = FakeJudge::new("test", true);
    judge.push_answer(Some(
        json!({"route": {"choice": second, "confidence": 0.9}}),
    ));
    h.controller.set_voice_route_judge(Some(Arc::new(judge)));
    assert!(route(&h, "Journal, today went well.", true));
    let history = h.controller.query_history(Default::default()).unwrap();
    assert_eq!(history[0].source, "action");
    assert_eq!(history[0].source_name.as_deref(), Some("Action · Journal"));
    assert!(
        h.keys.actions().is_empty(),
        "the action already has the words"
    );
    assert!(
        h.emitter.events().iter().any(
            |(name, p)| name == "toast" && p["message"].as_str().is_some_and(|m| m == "Copied")
        )
    );
}

#[test]
fn declining_the_judge_cancels_and_disabled_routing_refuses_capture() {
    let h = routing_harness("none");
    add_action(&h, "Todo");
    assert!(!route(&h, "Todo buy milk", false));
    assert!(saved_words(&h).is_empty());

    h.controller
        .patch_core_settings(&patch(json!({"voice_routing_enabled": false})))
        .unwrap();
    assert_unavailable(&h, "off");
}

fn assert_unavailable(h: &TestHarness, reason: &str) {
    let err = h
        .controller
        .start_route_by_voice_dictation()
        .unwrap_err()
        .to_string();
    assert!(err.contains(reason), "{err}");
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, p)| name == "toast" && p["message"] == err)
    );
    assert_eq!(
        h.controller.get_dictation_state(),
        ow_core::DictationState::Idle
    );
    assert!(saved_words(h).is_empty());
    assert!(h.keys.actions().is_empty());
}

#[test]
fn route_requires_a_judge_an_action_and_an_explicit_shortcut_before_capture() {
    let h = routing_harness("none");
    assert_unavailable(&h, "action");
    add_action(&h, "Todo");
    assert!(h.controller.voice_routing_status().ready);
    h.controller
        .patch_core_settings(&patch(json!({"typesafe_enabled": false})))
        .unwrap();
    assert_unavailable(&h, "Fast judgments");
    h.controller
        .patch_core_settings(&patch(json!({"typesafe_enabled": true})))
        .unwrap();
    h.controller
        .update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
            route_by_voice_hotkey: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert_unavailable(&h, "shortcut");
}

#[test]
fn changing_a_save_folder_keeps_old_recordings_usable_and_in_backups() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let dictate = |text: &str| {
        h.speech.push_response(Ok(Transcript {
            text: text.to_owned(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        std::thread::sleep(Duration::from_millis(60));
        c.stop_dictation().unwrap().entry.expect("saved")
    };
    let first = dictate("first words");
    let other = h._temp.path().join("elsewhere");
    let state = c
        .set_save_folder("main", &other.display().to_string(), true)
        .expect("move");
    assert_eq!(state.moved.recordings, 1);
    let audio = |id: &str| {
        c.get_history_entry(id)
            .unwrap()
            .unwrap()
            .audio_path
            .unwrap()
    };
    assert!(audio(&first.id).starts_with(&other.display().to_string()));

    // A full backup includes files outside the data folder.
    let archive = c.paths().backups_dir.join("moved.owbackup");
    let info = c.create_backup(Some(archive), true).expect("backup");
    let name = std::path::Path::new(&audio(&first.id))
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        info.members.iter().any(|m| m.path.ends_with(&name)),
        "{:?}",
        info.members
    );

    // Leaving files behind keeps them, and new ones use the new folder.
    let second = dictate("second words");
    c.set_save_folder("main", "", false).expect("reset");
    let third = dictate("third words");
    assert!(std::path::Path::new(&audio(&second.id)).is_file());
    assert!(audio(&second.id).starts_with(&other.display().to_string()));
    assert!(!audio(&third.id).starts_with(&other.display().to_string()));
    assert!(c.delete_history_entry(&second.id).unwrap());
    assert!(!std::path::Path::new(&second.audio_path.unwrap()).exists());

    assert!(c.set_save_folder("main", "not/absolute", false).is_err());
    assert!(c.set_save_folder("everything", "", false).is_err());
}

#[test]
fn settings_pages_save_valid_keys_and_refuse_the_rest() {
    let h = build_harness(vec![]);
    let saved = h
        .controller
        .patch_core_settings(&patch(json!({
            "meeting_end_redecode": true,
            "walkthrough_page_size": "letter"
        })))
        .expect("save");
    assert_eq!(saved["meeting_end_redecode"], true);
    let core = h.controller.core_settings_snapshot();
    assert!(core.meetings.meeting_end_redecode);
    assert!(
        h.controller
            .patch_core_settings(&patch(json!({"remote_host_enabled": true})))
            .is_err()
    );
    assert_eq!(h.controller.core_settings_snapshot(), core);
}

#[test]
fn shortcut_rows_validate_current_settings_without_replacing_other_edits() {
    use ow_automation::actions::{ActionShaping, desktop::ActionEdit};
    use ow_platform::hotkeys::ConflictKind::{Action, Profile, Transform};
    let h = build_harness(vec![]);
    let c = &h.controller;
    let profile = &c.list_cleanup_profiles().profiles[0];
    let transform = &c.list_transforms()[0];
    let cancel = c.get_settings().cancel_hotkey;
    assert!(c.set_binding_hotkey(Profile, &profile.id, &cancel).is_err());
    c.set_binding_hotkey(Profile, &profile.id, "ctrl+alt+f8")
        .unwrap();
    assert!(
        c.set_binding_hotkey(Transform, &transform.id, "ctrl+alt+f8")
            .is_err()
    );
    assert_eq!(c.list_transforms()[0].hotkey, transform.hotkey);
    c.set_binding_hotkey(Transform, &transform.id, "ctrl+alt+f9")
        .unwrap();
    assert_eq!(c.list_transforms()[0].instruction, transform.instruction);
    assert!(c.set_binding_hotkey(Profile, "missing", "").is_err());
    assert!(c.set_binding_hotkey(Transform, "missing", "").is_err());
    assert!(c.set_binding_hotkey(Action, "missing", "").is_err());

    let id = add_action(&h, "File notes");
    let base = c.list_automation_actions()[0].to_action().normalized();
    let mut draft = base.clone();
    draft.shaping = ActionShaping::Raw;
    draft.spoken_names = vec!["save notes".into(), "file this".into()];
    c.save_action_edit(ActionEdit {
        baseline: Some(base),
        draft,
    })
    .unwrap();
    c.set_action_enabled(&id, false).unwrap();
    let previous = c.core_settings_snapshot().automation.actions[0].clone();
    assert!(c.set_binding_hotkey(Action, &id, "ctrl+alt+f9").is_err());
    c.set_binding_hotkey(Action, &id, "ctrl+alt+j").unwrap();
    assert!(!c.list_automation_actions()[0].enabled);
    c.set_binding_hotkey(Action, &id, "").unwrap();
    assert_eq!(c.core_settings_snapshot().automation.actions[0], previous);
}

#[test]
fn profile_and_start_choice_commit_together_without_changing_cleanup() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let enabled = c.get_settings().cleanup_enabled;
    let mut profiles = c.list_cleanup_profiles().profiles;
    let first = profiles.remove(0);
    let mut other = profiles.remove(0);
    let save =
        |p: &CleanupProfile, value| c.save_cleanup_profile_with_start(p, Some(value)).unwrap();
    assert_eq!(save(&first, true).selected_id, first.id);
    assert_eq!(save(&other, false).selected_id, first.id);
    other.name.clear();
    assert!(
        c.save_cleanup_profile_with_start(&other, Some(true))
            .is_err()
    );
    assert_eq!(c.list_cleanup_profiles().selected_id, first.id);
    assert!(save(&first, false).selected_id.is_empty());
    assert_eq!(c.get_settings().cleanup_enabled, enabled);
}

#[tokio::test]
async fn two_windows_rebind_a_recording_profile_without_restoring_a_deleted_shortcut() {
    use ow_platform::hotkeys::{ConflictKind::Profile, RawInputEvent};
    let h = build_harness(vec![]);
    let c = Arc::new(h.controller);
    let runtime = c.hotkey_runtime();
    runtime.start(c.clone());
    // Exercise the installed fake matcher only, never act on injected keys.
    runtime.set_capture_suspended(true);
    let press = |key: &str, timestamp_secs: f64| {
        let send = |pressed| {
            h.hotkeys.inject_event(RawInputEvent::Key {
                key: key.into(),
                pressed,
                injected: false,
                extra_info: 0,
                timestamp_secs,
            })
        };
        let result = send(true);
        send(false);
        result.events
    };
    let library = c.list_cleanup_profiles();
    let mut draft = library.profiles[0].clone();
    let other = &library.profiles[1].id;
    draft.hotkey = "f16".into();
    c.save_cleanup_profile_with_start(&draft, Some(true))
        .unwrap();
    let binding = format!("cleanup_profile:{}", draft.id);
    assert_eq!(press("f16", 1.)[0].action, binding);
    c.start_profile_dictation(&draft.id).unwrap();
    assert_eq!(c.recording_profile().unwrap().hotkey, "f16");

    // The Hotkeys window changes the binding while the profile editor has
    // unsaved instructions. Quick Record also chooses another Start profile.
    c.set_binding_hotkey(Profile, &draft.id, "f17").unwrap();
    c.select_cleanup_profile(other).unwrap();
    draft.instructions = "Use a short title.".into();
    let saved = c.save_profile_edit(&draft, None, Some("f16")).unwrap();
    assert_eq!(&saved.selected_id, other);
    assert_eq!(saved.profiles[0].hotkey, "f17");
    assert_eq!(saved.profiles[0].instructions, draft.instructions);
    assert!(press("f16", 2.).is_empty());
    assert_eq!(press("f17", 3.)[0].action, binding);
    assert_eq!(c.recording_profile().unwrap().hotkey, "f17");
    draft.hotkey = "f18".into();
    assert!(c.save_profile_edit(&draft, None, Some("f16")).is_err());
    assert!(press("f18", 4.).is_empty());

    c.delete_cleanup_profile(&draft.id).unwrap();
    assert!(
        c.save_profile_edit(&draft, Some(true), Some("f17"))
            .is_err()
    );
    assert_eq!(&c.list_cleanup_profiles().selected_id, other);
    assert!(press("f17", 5.).is_empty() && press("f18", 6.).is_empty());
    let recording = c.recording_profile().unwrap();
    assert_eq!(recording.id, draft.id);
    assert!(recording.hotkey.is_empty());
    c.cancel_dictation().unwrap();
    runtime.stop(&c);
}

#[test]
fn profiles_are_saved_selected_and_picked_by_the_focused_app() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let mut ticket = c.list_cleanup_profiles().profiles[0].clone();
    ticket.targets = vec!["Linear".to_owned()];
    ticket.hotkey = "ctrl+alt+j".to_owned();
    let library = c.save_cleanup_profile(&ticket).expect("save profile");
    assert_eq!(library.profiles[0].targets, ["Linear"]);
    assert!(!c.detect_hotkey_conflicts("Ctrl+Alt+J", None).valid);

    // Another profile cannot claim the same app.
    let rival = CleanupProfile {
        id: "rival".to_owned(),
        name: "Rival".to_owned(),
        hotkey: String::new(),
        targets: vec!["linear".to_owned()],
        ..ticket.clone()
    };
    assert!(c.save_cleanup_profile(&rival).is_err());

    // The dictation prompt carries the profile that matches the focused app.
    h.focus.set_current(Some(FocusSnapshot {
        app_name: "Linear".to_owned(),
        app_id: "linear.exe".to_owned(),
        ..Default::default()
    }));
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".to_owned()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "the login page is broken".to_owned(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    c.stop_dictation().unwrap();
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, payload)| name == "overlay:state"
                && payload["recordingDestination"] == ticket.name)
    );
    let prompts: Vec<String> = h
        .llm
        .recorded_requests()
        .iter()
        .map(|r| Value::from(r.messages.clone()).to_string())
        .collect();
    assert!(
        prompts.iter().any(|p| p.contains("clear support ticket")),
        "profile instructions reach the model: {prompts:?}"
    );

    assert_eq!(
        c.select_cleanup_profile("email").unwrap().selected_id,
        "email"
    );
    assert!(c.select_cleanup_profile("gone").is_err());
    assert!(
        c.select_cleanup_profile("standard-cleanup")
            .unwrap()
            .selected_id
            .is_empty()
    );
    assert!(c.get_settings().cleanup_enabled);
    c.select_cleanup_profile("email").unwrap();
    assert!(c.get_settings().cleanup_enabled);
    c.select_cleanup_profile("").unwrap();
    assert!(!c.get_settings().cleanup_enabled);
    c.select_cleanup_profile("email").unwrap();
    assert!(!c.get_settings().cleanup_enabled);
    let left = c.delete_cleanup_profile("email").unwrap();
    assert!(left.selected_id.is_empty());
}

#[test]
fn plain_dictation_skips_app_profiles_but_explicit_profiles_still_run() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    let mut ticket = c.list_cleanup_profiles().profiles[0].clone();
    ticket.targets = vec!["Linear".into()];
    ticket.hotkey = "ctrl+alt+j".into();
    c.save_cleanup_profile(&ticket).unwrap();
    h.focus.set_current(Some(FocusSnapshot {
        app_name: "Linear".into(),
        app_id: "linear.exe".into(),
        ..Default::default()
    }));
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        ..Default::default()
    })
    .unwrap();
    c.select_cleanup_profile("").unwrap();

    let words = |text: &str| {
        h.speech.push_response(Ok(Transcript {
            text: text.into(),
            ..Default::default()
        }));
    };
    words("keep this thought private");
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    let entry = c.stop_dictation().unwrap().entry.unwrap();
    assert_eq!(entry.text, "keep this thought private");
    assert!(h.llm.recorded_requests().is_empty());

    // A shortcut authorizes this recording only. Even a different profile
    // shortcut pressed to stop it must preserve the original choice.
    words("the login page is broken");
    h.llm.push_text_reply("Login problem");
    c.hotkey_runtime().sync_bindings(c);
    c.run_saved_shortcut("cleanup_profile:support-ticket");
    let live = c.recording_profile().unwrap();
    assert_eq!(live.name, "Support ticket");
    assert_eq!(live.hotkey, "ctrl+alt+j");
    assert!(h.emitter.events().iter().any(|(name, event)| {
        name == "dictation:state"
            && event["state"] == "recording"
            && event["profile"]
                == json!({"id":"support-ticket","name":"Support ticket","hotkey":"ctrl+alt+j"})
    }));
    std::thread::sleep(Duration::from_millis(60));
    c.run_saved_shortcut("cleanup_profile:email");
    assert!(c.recording_profile().is_none());
    let history = c.query_history(Default::default()).unwrap();
    let saved = history
        .iter()
        .find(|row| row.text == "Login problem")
        .unwrap();
    assert_eq!(
        saved.source_name.as_deref(),
        Some("Quick Record · Support ticket")
    );
    assert!(saved.dictation_stats.is_none());
    let requests = h.llm.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert!(
        json!(requests[0].messages)
            .to_string()
            .contains("clear support ticket")
    );
    assert!(c.list_cleanup_profiles().selected_id.is_empty());
    assert!(!c.get_settings().cleanup_enabled);

    c.select_cleanup_profile("email").unwrap();
    assert!(dictation_prompt(&h, "please reply to Sam").contains("professional email"));
    assert!(!c.get_settings().cleanup_enabled);
}

#[test]
fn default_cleanup_requires_consent_at_start_and_when_the_words_are_ready() {
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        ..Default::default()
    })
    .unwrap();
    for (before, after) in [("standard-cleanup", ""), ("", "standard-cleanup")] {
        c.select_cleanup_profile(before).unwrap();
        h.speech.push_response(Ok(Transcript {
            text: "Private words".into(),
            ..Default::default()
        }));
        c.start_dictation().unwrap();
        assert_eq!(c.recording_profile().is_some(), !before.is_empty());
        c.select_cleanup_profile(after).unwrap();
        assert!(c.recording_profile().is_none());
        std::thread::sleep(Duration::from_millis(60));
        let entry = c.stop_dictation().unwrap().entry.unwrap();
        assert_eq!(entry.text, "Private words");
        assert!(entry.dictation_stats.unwrap().profile.is_none());
        assert!(h.llm.recorded_requests().is_empty());
    }
}

#[test]
fn one_time_standard_profile_and_restyles_leave_start_history_and_clipboard_alone() {
    use ow_platform::clipboard::ClipboardPort;
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    c.select_cleanup_profile("email").unwrap();
    assert!(c.start_profile_dictation("deleted").is_err());
    h.speech.push_response(Ok(Transcript {
        text: "um the login page is broken".into(),
        ..Default::default()
    }));
    h.llm.push_text_reply("Original saved rewrite.");
    c.start_profile_dictation("standard-cleanup").unwrap();
    let profile = c.recording_profile().unwrap();
    assert_eq!(profile.id, "standard-cleanup");
    std::thread::sleep(Duration::from_millis(60));
    let entry = c.stop_dictation().unwrap().entry.unwrap();
    assert_eq!(entry.dictation_stats.unwrap().profile, Some(profile));
    assert_eq!(entry.source_name.as_deref(), Some("Quick Record"));
    assert_eq!(entry.text, "Original saved rewrite.");
    assert_eq!(c.list_cleanup_profiles().selected_id, "email");
    assert!(!c.get_settings().cleanup_enabled);

    let clipboard = h.clipboard.snapshot().unwrap();
    let events = h.emitter.events().len();
    h.llm.push_text_reply("New ticket.");
    assert_eq!(
        c.restyle_dictation(&entry.id, "support-ticket").unwrap(),
        "New ticket."
    );
    h.llm.push_text_reply("New email.");
    assert_eq!(
        c.restyle_dictation(&entry.id, "email").unwrap(),
        "New email."
    );
    let calls = h.llm.recorded_requests();
    assert_eq!(calls.len(), 3);
    assert!(
        !json!(calls[0].messages)
            .to_string()
            .contains("professional email")
    );
    for call in &calls[1..] {
        let messages = json!(call.messages).to_string();
        assert!(messages.contains("um the login page is broken"));
        assert!(!messages.contains("Original saved rewrite.") && !messages.contains("New ticket."));
    }
    assert!(c.restyle_dictation(&entry.id, "deleted").is_err());
    assert!(c.restyle_dictation("missing", "email").is_err());
    assert_eq!(h.llm.recorded_requests().len(), 3);
    assert_eq!(h.clipboard.snapshot().unwrap(), clipboard);
    assert_eq!(
        c.get_history_entry(&entry.id).unwrap().unwrap().text,
        entry.text
    );
    assert!(
        h.emitter.events()[events..]
            .iter()
            .all(|(event, _)| !matches!(
                event.as_str(),
                "overlay:state" | "history:changed" | "openwhisper://history-added"
            ))
    );
    assert_eq!(c.recording_profile(), None);
    c.start_dictation().unwrap();
    assert_eq!(c.recording_profile().unwrap().id, "email");
    c.cancel_dictation().unwrap();
}

fn dictation_prompt(h: &TestHarness, text: &str) -> String {
    h.speech.push_response(Ok(Transcript {
        text: text.into(),
        ..Default::default()
    }));
    h.llm.push_text_reply("Ready.");
    let count = h.llm.recorded_requests().len();
    h.controller.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    h.controller.stop_dictation().unwrap();
    let calls = h.llm.recorded_requests();
    assert!(calls.len() > count);
    Value::from(calls.last().unwrap().messages.clone()).to_string()
}

#[test]
fn cleanup_obeys_cursor_exclusions_and_app_style_preferences() {
    use openwhisper_app_lib::controller::{UiAppSettingsPatch, UiAppStyleRuleInput};
    use ow_platform::focus::CaretContext;
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    c.upsert_app_style(UiAppStyleRuleInput {
        id: None,
        app_name: "Slack".into(),
        category: "chat".into(),
        tone: "casual".into(),
        custom_instruction: "CUSTOM_STYLE_DIRECTIVE".into(),
        enabled: true,
    })
    .unwrap();
    h.focus.set_current(Some(FocusSnapshot {
        app_id: "slack.exe".into(),
        app_name: "Slack".into(),
        pid: 42,
        caret_context: Some(CaretContext {
            before_caret: Some("PRIVATE_CARET".into()),
            ..Default::default()
        }),
        selected_text: Some("PRIVATE_SELECTION".into()),
        ..Default::default()
    }));
    let p = dictation_prompt(&h, "check the project schedule");
    assert!(p.contains("CUSTOM_STYLE_DIRECTIVE"));
    assert!(p.contains("work chat message"));
    assert!(!p.contains("Slack"));
    assert!(!p.contains("PRIVATE_CARET"));
    c.patch_core_settings(&patch(json!({
        "app_context_read_text": true, "app_styles_enabled": false, "dictionary_learn_enabled":false,
        "app_context_excluded_apps":[" slack ", "Slack", "  "],
        "app_style_tones":{"work":"very_casual"}, "transcript_cleanup_reasoning":"medium"
    }))).unwrap();
    let persisted = c.get_core_settings();
    assert_eq!(
        persisted["app_context_excluded_apps"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(persisted["app_style_tones"]["work"], "very_casual");
    assert_eq!(persisted["transcript_cleanup_reasoning"], "medium");
    assert!(
        c.patch_core_settings(&patch(json!({"app_style_tones":{"work":"junk"}})))
            .is_err()
    );
    let p = dictation_prompt(&h, "check the project schedule");
    assert!(!p.contains("PRIVATE_CARET") && !p.contains("CUSTOM_STYLE_DIRECTIVE"));
    c.patch_core_settings(&patch(json!({"app_context_excluded_apps":[]})))
        .unwrap();
    let p = dictation_prompt(&h, "check the project schedule");
    assert!(p.contains("PRIVATE_CARET"));
    assert!(!p.contains("PRIVATE_SELECTION") && !p.contains("CUSTOM_STYLE_DIRECTIVE"));
    c.patch_core_settings(&patch(
        json!({"app_context_enabled":false, "app_styles_enabled":true}),
    ))
    .unwrap();
    let p = dictation_prompt(&h, "check the project schedule");
    assert!(!p.contains("PRIVATE_CARET") && !p.contains("CUSTOM_STYLE_DIRECTIVE"));
}

#[test]
fn saved_app_and_site_rules_reach_the_prompt_and_yield_to_profiles() {
    use openwhisper_app_lib::controller::{UiAppSettingsPatch, UiAppStyleRuleInput};
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    c.patch_core_settings(&patch(json!({
        "app_context_enabled":true,
        "app_context_read_text":false,
        "app_styles_enabled":true,
        "app_style_tones":{"personal":"very_casual","work":"casual","email":"formal"}
    })))
    .unwrap();
    let save = |name: &str, category: &str, instruction: &str, enabled| {
        c.upsert_app_style(UiAppStyleRuleInput {
            id: None,
            app_name: name.into(),
            category: category.into(),
            tone: "inherit".into(),
            custom_instruction: instruction.into(),
            enabled,
        })
        .unwrap()
    };
    let prompt = |id: &str, name: &str, title: &str| {
        h.focus.set_current(Some(FocusSnapshot {
            app_id: id.into(),
            app_name: name.into(),
            window_title: title.into(),
            pid: 42,
            ..Default::default()
        }));
        dictation_prompt(&h, "check the project schedule")
    };
    save("Chrome", "work", "BROWSER_ONLY", true);
    assert!(prompt("chrome.exe", "Chrome", "Notes - Chrome").contains("BROWSER_ONLY"));
    let gmail = || prompt("chrome.exe", "Chrome", "Private - Gmail - Chrome");
    assert!(!gmail().contains("BROWSER_ONLY"));
    save("Gmail", "personal", "", true);
    assert_eq!(
        c.core_settings_snapshot().personalize.app_style_overrides[0]["match"],
        "Gmail"
    );
    let p = gmail();
    assert!(p.contains("very casual") && p.contains("personal message"));
    assert!(!p.contains("Gmail") && !p.contains("Chrome") && !p.contains("Private"));
    c.patch_core_settings(&patch(
        json!({"app_style_tones":{"personal":"casual","work":"casual"}}),
    ))
    .unwrap();
    let p = gmail();
    assert!(p.contains("personal message") && !p.contains("very casual"));
    save("Gmail", "personal", "", false);
    assert!(!gmail().contains("personal message"));
    let restored = save("Gmail", "personal", "", true);
    assert_eq!(c.list_app_styles().unwrap().len(), 2);
    assert!(gmail().contains("personal message"));
    assert!(c.delete_app_style(&restored.id).unwrap());
    assert!(!gmail().contains("personal message"));
    save("Terminal", "work", "TERMINAL_ONLY", true);
    let p = prompt("org.gnome.console", "Console", "Notes");
    assert!(p.contains("TERMINAL_ONLY") && p.contains("never insert line breaks"));
    let p = prompt("notepad.exe", "Notepad", "Terminal - Gmail");
    assert!(!p.contains("TERMINAL_ONLY") && !p.contains("personal message"));

    let mut profile = c.list_cleanup_profiles().profiles[0].clone();
    profile.targets = vec!["Google Chat".into()];
    c.save_cleanup_profile(&profile).unwrap();
    save("Google Chat", "personal", "SITE_ONLY", true);
    let p = prompt("chrome.exe", "Chrome", "Inbox - Google Chat - Chrome");
    assert!(p.contains("clear support ticket"));
    assert!(!p.contains("SITE_ONLY") && !p.contains("BROWSER_ONLY"));
}

#[test]
fn dictionary_priority_variants_and_snippet_switch_reach_live_dictation() {
    use openwhisper_app_lib::controller::{
        UiAppSettingsPatch, UiDictionaryEntryInput, UiSnippetEntryInput,
    };
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    let word = c
        .upsert_dictionary_entry(UiDictionaryEntryInput {
            id: None,
            phrase: "par a keet, pair a kit;PAR A KEET".into(),
            replacement: "Parakeet".into(),
            case_sensitive: false,
            notes: None,
        })
        .unwrap();
    assert_eq!(word.phrase, "par a keet, pair a kit");
    c.set_dictionary_starred(&word.id, true).unwrap();
    assert!(c.list_dictionary().unwrap()[0].starred);
    assert!(!c.get_runtime_status().recognition_hints);
    c.upsert_snippet_entry(UiSnippetEntryInput {
        allow_clipboard: false,
        formatted: true,
        id: None,
        trigger: "my signature".into(),
        expansion: "Signed by **Alex**".into(),
        category: "General".into(),
        enabled: true,
    })
    .unwrap();
    c.patch_core_settings(&patch(json!({"snippets_enabled": false})))
        .unwrap();
    let p = dictation_prompt(&h, "test pair a kit and par a keet with my signature");
    assert!(
        p.contains("test Parakeet and Parakeet with my signature"),
        "{p}"
    );
    assert!(!p.contains("Signed by Alex"));
    let p = dictation_prompt(&h, "other words only");
    assert!(p.contains("Parakeet"));
    c.patch_core_settings(&patch(json!({"snippets_enabled": true})))
        .unwrap();
    let p = dictation_prompt(&h, "add my signature");
    assert!(p.contains("[[S1]]") && !p.contains("Signed by"), "{p}");
    // Mock reply dropped the placeholder. The entire local expansion must survive.
    assert!(saved_words(&h).contains(&"add Signed by Alex".to_owned()));
    c.update_settings(UiAppSettingsPatch {
        auto_paste: Some(false),
        copy_to_clipboard: Some(true),
        ..Default::default()
    })
    .unwrap();
    let prior_calls = h.llm.recorded_requests().len();
    h.speech.push_response(Ok(Transcript {
        text: "my signature".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        c.stop_dictation().unwrap().entry.unwrap().text,
        "Signed by Alex"
    );
    assert_eq!(h.llm.recorded_requests().len(), prior_calls);
    use ow_platform::clipboard::ClipboardPort;
    let copy = h.clipboard.snapshot().unwrap();
    assert_eq!(copy.text.as_deref(), Some("Signed by Alex"));
    assert!(copy.html.unwrap().contains("<b>Alex</b>"));
    c.update_settings(UiAppSettingsPatch {
        cleanup_enabled: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "add my signature".into(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    let entry = c.stop_dictation().unwrap().entry.unwrap();
    assert!(entry.text.contains("Signed by Alex"));
}

#[test]
fn an_undone_ai_spelling_is_protected_after_the_delayed_reread() {
    use openwhisper_app_lib::controller::UiAppSettingsPatch;
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        auto_paste: Some(true),
        ..Default::default()
    })
    .unwrap();
    c.patch_core_settings(&patch(json!({
        "app_context_enabled":true, "app_context_read_text":true, "dictionary_learn_enabled":true
    })))
    .unwrap();
    let field = |text: &str| {
        Some(FocusSnapshot {
            app_id: "Editor.exe".into(),
            app_name: "Editor".into(),
            pid: 10,
            window_handle: Some("12".into()),
            caret_context: Some(ow_platform::focus::CaretContext {
                before_caret: Some(text.into()),
                after_caret: Some(String::new()),
                is_password_field: false,
            }),
            ..Default::default()
        })
    };
    h.focus.set_current(field(""));
    h.speech.push_response(Ok(Transcript {
        text: "Please ping Ksenia today".into(),
        ..Default::default()
    }));
    h.llm.push_text_reply("Please ping Sonia today.");
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(65));
    let result = c.stop_dictation().unwrap();
    assert_eq!(result.entry.unwrap().text, "Please ping Sonia today.");
    assert!(c.list_dictionary().unwrap().is_empty());
    h.focus.set_current(field("Please ping Ksenia today."));
    let until = std::time::Instant::now() + Duration::from_secs(8);
    while c.list_dictionary().unwrap().is_empty() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    let words = c.list_dictionary().unwrap();
    assert_eq!(words.len(), 1);
    assert!(words[0].learned && words[0].protected);
    assert_eq!(words[0].replacement, "Ksenia");
}

#[test]
fn clipboard_variable_needs_local_consent_and_never_enters_the_cleanup_request() {
    use openwhisper_app_lib::controller::{UiAppSettingsPatch, UiSnippetEntryInput};
    use ow_platform::clipboard::ClipboardPort;
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        auto_paste: Some(false),
        copy_to_clipboard: Some(false),
        ..Default::default()
    })
    .unwrap();
    h.focus.set_current(Some(FocusSnapshot {
        app_id: "mail.exe".into(),
        app_name: "Mail".into(),
        ..Default::default()
    }));
    let mut input = UiSnippetEntryInput {
        id: None,
        trigger: "my token".into(),
        expansion: "{{app_name}} {{clipboard}}".into(),
        formatted: false,
        category: "General".into(),
        enabled: true,
        allow_clipboard: false,
    };
    let saved = c.upsert_snippet_entry(input.clone()).unwrap();
    h.clipboard.write_text("CLIPBOARD_VALUE").unwrap();
    let request = dictation_prompt(&h, "insert my token");
    assert!(!request.contains("CLIPBOARD_VALUE"));
    assert!(saved_words(&h).contains(&"insert Mail {{clipboard}}".to_owned()));
    input.id = Some(saved.id);
    input.allow_clipboard = true;
    c.upsert_snippet_entry(input).unwrap();
    assert!(c.list_snippets().unwrap()[0].allow_clipboard);
    let request = dictation_prompt(&h, "insert my token");
    assert!(!request.contains("CLIPBOARD_VALUE"));
    assert!(saved_words(&h).contains(&"insert Mail CLIPBOARD_VALUE".to_owned()));
}

#[test]
fn program_recordings_keep_their_source_use_scratchpad_and_respect_audio_limits() {
    use ow_core::JobSource;
    let h = action_harness();
    let c = &h.controller;
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        retention_mode: Some("count".into()),
        retention_max_count: Some(1),
        ..Default::default()
    })
    .unwrap();
    let action_id = add_action(&h, "Copy my note");
    let channel = c
        .save_action_edit(
            serde_json::from_value(json!({
                "baseline":null, "draft":{"id":"", "name":"Send to channel", "kind":"channel"}
            }))
            .unwrap(),
        )
        .unwrap();
    for (source, label) in [(JobSource::Api, "api"), (JobSource::Mcp, "mcp")] {
        assert!(c.start_action_dictation_from(&channel.id, source).is_err());
        h.speech.push_response(Ok(Transcript {
            text: format!("{label} words"),
            ..Default::default()
        }));
        c.start_action_dictation_from(&action_id, source).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let entry = c.stop_dictation().unwrap().entry.unwrap();
        assert_eq!(entry.source, "action");
        assert!(
            h.emitter
                .events()
                .iter()
                .any(|(name, p)| name == "window:control"
                    && p["action"] == "show_in_scratchpad"
                    && p["text"] == format!("{label} words"))
        );
        assert!(
            h.emitter
                .events()
                .iter()
                .any(|(name, p)| name == "overlay:state"
                    && p["state"] == "MomentNotice"
                    && p["noticeText"] == "Put in the Scratchpad")
        );
        let events = c.event_bus().recent(20, None);
        for kind in ["recording.started", "action.ran", "transcription.completed"] {
            let event = events
                .iter()
                .find(|event| event.event_type == kind && event.data["source"] == label)
                .unwrap();
            assert_eq!(event.data["action_id"], action_id);
            if kind == "action.ran" {
                assert_eq!(event.data["output"], "scratchpad");
            } else {
                assert_eq!(event.data["mode"], "action");
            }
        }
    }
    assert!(h.keys.actions().is_empty());
    let saved = c.query_history(Default::default()).unwrap();
    assert_eq!(saved.len(), 2);
    assert!(saved[0].audio_path.is_some());
    assert!(saved[1].audio_path.is_none());
}

fn action_harness() -> TestHarness {
    use ow_audio::{FakeAudioBackend, FakeAudioSource};
    let audio = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16000,
        channels: 1,
    }));
    audio.set_scripted_pacing(320, Duration::from_millis(2));
    common::with_action_prompts(
        tempfile::TempDir::new().unwrap(),
        vec![],
        false,
        audio,
        None,
        Default::default(),
        true,
    )
}

#[test]
fn quick_record_webhook_shows_pre_cleanup_words_and_only_allowed_app_identity() {
    let h = action_harness();
    let c = &h.controller;
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    let action = c
        .upsert_automation_action(AutomationActionInput {
            id: None,
            name: "Post Note".into(),
            kind: "webhook".into(),
            target: "https://example.invalid/note".into(),
            voice_trigger: "note".into(),
            hotkey: None,
            require_confirmation: true,
            enabled: true,
        })
        .unwrap();
    h.focus.set_current(Some(FocusSnapshot {
        app_id: "notes.exe".into(),
        app_name: "Notes".into(),
        window_title: "Private title".into(),
        selected_text: Some("Private selection".into()),
        ..Default::default()
    }));
    for (index, excluded) in [false, true].into_iter().enumerate() {
        let exclusions = if excluded { vec!["notes.exe"] } else { vec![] };
        c.patch_core_settings(&patch(json!({
            "app_context_enabled":true, "app_context_excluded_apps": exclusions
        })))
        .unwrap();
        h.speech.push_response(Ok(Transcript {
            text: "send my note".into(),
            ..Default::default()
        }));
        h.llm.push_text_reply("Send my note.");
        c.start_action_dictation(action.id.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        std::thread::scope(|scope| {
            let stop = scope.spawn(|| c.stop_dictation());
            let end = std::time::Instant::now() + Duration::from_secs(5);
            let payload = loop {
                if let Some((_, payload)) = h
                    .emitter
                    .events()
                    .into_iter()
                    .filter(|(key, p)| key == "consent:request" && p["kind"] == "action_delivery")
                    .nth(index)
                {
                    break payload;
                }
                if std::time::Instant::now() > end || stop.is_finished() {
                    c.desktop_consent_gate().cancel_all();
                    panic!("Missing webhook disclosure");
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            // Do not allow an HTTP request, even if a later assertion fails.
            assert!(
                c.desktop_consent_gate()
                    .respond(payload["requestId"].as_str().unwrap(), false)
            );
            assert!(stop.join().unwrap().unwrap().entry.is_none());
            assert_eq!(payload["destination"], "https://example.invalid/note");
            let detail: Value = serde_json::from_str(payload["detail"].as_str().unwrap()).unwrap();
            assert_eq!(detail["text"], "Send my note.");
            assert_eq!(detail["raw_text"], "send my note");
            assert!(detail["language"].is_string());
            assert!(!detail.to_string().contains("Private"));
            if excluded {
                assert_eq!(detail["app"], Value::Null);
            } else {
                assert_eq!(detail["app"]["id"], "notes.exe");
                assert_eq!(detail["app"]["name"], "Notes");
            }
        });
    }
    assert!(saved_words(&h).is_empty());
}

#[test]
fn cancel_closes_only_the_current_action_prompt_and_leaves_no_reply() {
    use ow_audio::{FakeAudioBackend, FakeAudioSource};
    use std::time::Instant;
    let audio = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16000,
        channels: 1,
    }));
    audio.set_scripted_pacing(320, Duration::from_millis(2));
    let h = common::with_action_prompts(
        tempfile::TempDir::new().unwrap(),
        vec![],
        false,
        audio,
        None,
        Default::default(),
        true,
    );
    let c = &h.controller;
    let action = c
        .upsert_automation_action(AutomationActionInput {
            id: None,
            name: "Review".into(),
            kind: "open_link".into(),
            target: "https://example.invalid/?q={{text}}".into(),
            voice_trigger: "review".into(),
            hotkey: None,
            require_confirmation: true,
            enabled: true,
        })
        .unwrap();
    h.speech.push_response(Ok(Transcript {
        text: "private words".into(),
        ..Default::default()
    }));
    c.start_action_dictation(action.id).unwrap();
    std::thread::sleep(Duration::from_millis(60));
    std::thread::scope(|scope| {
        let stop = scope.spawn(|| c.stop_dictation());
        let end = Instant::now() + Duration::from_secs(5);
        let request = loop {
            if let Some((_, payload)) = h.emitter.events().into_iter().find(|(key, payload)| {
                key == "consent:request" && payload["kind"] == "action_delivery"
            }) {
                break payload["requestId"].as_str().unwrap().to_owned();
            }
            if Instant::now() > end || stop.is_finished() {
                c.desktop_consent_gate().cancel_all();
                panic!("Action did not reach the consent gate");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        c.cancel_dictation().unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while !stop.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        if !stop.is_finished() {
            c.desktop_consent_gate().cancel_all();
            panic!("Cancel left action waiting on consent");
        }
        assert!(stop.join().unwrap().unwrap().entry.is_none());
        assert!(!c.desktop_consent_gate().respond(&request, true));
        assert!(
            h.emitter
                .events()
                .iter()
                .any(|(key, val)| key == "consent:closed" && val["requestId"] == request)
        );
    });
    assert!(h.keys.actions().is_empty());
    assert!(saved_words(&h).is_empty());
}

#[test]
fn desktop_action_edit_migrates_legacy_actions_and_applies_their_format() {
    use ow_automation::actions::{ActionShaping, desktop::ActionEdit};
    let h = build_harness(vec![]);
    let c = &h.controller;
    c.update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
        cleanup_provider: Some("ollama".into()),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    let id = add_action(&h, "File notes");
    let base = c.list_automation_actions()[0].to_action().normalized();
    let mut edit = ActionEdit {
        baseline: Some(base.clone()),
        draft: base,
    };
    // The record shortcut is taken. Its default differs between platforms.
    edit.draft.hotkey = c.get_settings().record_toggle_hotkey;
    assert!(c.save_action_edit(edit.clone()).is_err());
    edit.draft.hotkey = "ctrl+shift+f8".into();
    edit.draft.shaping = ActionShaping::Profile("missing".into());
    assert!(c.save_action_edit(edit.clone()).is_err());
    edit.draft.shaping = ActionShaping::Raw;
    edit.draft.spoken_names = vec!["write notes".into(), "file this".into()];
    let saved = c.save_action_edit(edit).unwrap();
    assert_eq!(c.list_automation_actions().len(), 1);
    assert_eq!(
        c.core_settings_snapshot().automation.actions[0]["kind"],
        "clipboard"
    );
    assert!(!c.detect_hotkey_conflicts("Ctrl+Shift+F8", None).valid);
    let record = || {
        h.speech.push_response(Ok(Transcript {
            text: "the login page is broken".into(),
            ..Default::default()
        }));
        c.start_action_dictation(id.clone()).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        c.stop_dictation().unwrap();
    };
    record();
    assert!(h.llm.recorded_requests().is_empty());
    let mut draft = saved.clone();
    draft.shaping = ActionShaping::Profile(c.list_cleanup_profiles().profiles[0].id.clone());
    c.save_action_edit(ActionEdit {
        baseline: Some(saved),
        draft,
    })
    .unwrap();
    record();
    assert_eq!(h.llm.recorded_requests().len(), 1);
    assert!(h.keys.actions().is_empty());
    c.set_action_enabled(&id, false).unwrap();
    assert!(c.start_action_dictation(id).is_err());
}

#[test]
fn walkthrough_backups_use_the_python_layout_and_read_previous_rust_profiles() {
    use ow_core::{AppIdentity, AppPaths};
    use ow_db::storage::with_existing_captures;
    let old = tempfile::tempdir().unwrap();
    let legacy = old.path().join("walkthroughs");
    std::fs::create_dir_all(&legacy).unwrap();
    let paths = || {
        with_existing_captures(AppPaths::for_data_dir(
            old.path(),
            AppIdentity::openwhisper(),
        ))
    };
    assert_eq!(paths().walkthroughs_dir, legacy);
    std::fs::create_dir_all(old.path().join("captures")).unwrap();
    assert_eq!(paths().walkthroughs_dir, old.path().join("captures"));
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    let guide = ctrl.start_walkthrough("Save me".into()).unwrap();
    ctrl.capture_walkthrough_shot(&guide.id, None).unwrap();
    ctrl.stop_walkthrough(&guide.id).unwrap();
    for moved in [false, true] {
        if moved {
            let dir = h._temp.path().join("other-drive");
            ctrl.set_save_folder("captures", &dir.display().to_string(), true)
                .unwrap();
        }
        let archive = ctrl
            .paths()
            .backups_dir
            .join(format!("walkthrough-{moved}.owbackup"));
        let full = ctrl.create_backup(Some(archive.clone()), true).unwrap();
        assert!(
            full.members
                .iter()
                .any(|m| m.path == format!("data/captures/{}/walkthrough.json", guide.id))
        );
        let restored = tempfile::tempdir().unwrap();
        ow_db::backup::stage_restore(archive, restored.path()).unwrap();
        ow_db::backup::apply_staged_restore(restored.path())
            .unwrap()
            .unwrap();
        let after = AppPaths::for_data_dir(restored.path(), AppIdentity::openwhisper());
        assert!(
            after
                .walkthroughs_dir
                .join(&guide.id)
                .join("walkthrough.json")
                .is_file()
        );
    }
}
