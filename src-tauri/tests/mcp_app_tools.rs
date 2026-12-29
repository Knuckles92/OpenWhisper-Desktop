//! The MCP tools that need the running app, called the way the server calls them.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::controller::{AppController, UiHistoryQuery};
use openwhisper_app_lib::mcp_app_tools;
use ow_automation::mcp::app_tools::{app_tools, check_arguments, find_app_tool};
use ow_engine::Transcript;
use serde_json::{Value, json};

fn call(c: &Arc<AppController>, name: &str, args: Value) -> Result<Value, String> {
    let tool = find_app_tool(name).expect("listed tool");
    let args = check_arguments(tool, &args)?;
    mcp_app_tools::call(c, name, &args).map_err(|err| err.to_string())
}

fn ok(c: &Arc<AppController>, name: &str, args: Value) -> Value {
    call(c, name, args).unwrap_or_else(|err| panic!("{name}: {err}"))
}

fn allow(c: &AppController, patch: Value) {
    c.patch_core_settings(patch.as_object().unwrap()).unwrap();
}

fn app() -> (Arc<AppController>, TestHarness) {
    // The controller moves into an `Arc`; the rest of the harness keeps its fakes alive.
    let mut h = build_harness(vec![]);
    let spare = build_harness(vec![]).controller;
    let c = Arc::new(std::mem::replace(&mut h.controller, spare));
    (c, h)
}

fn dictate(c: &AppController, h: &TestHarness, words: &str) -> String {
    h.speech.push_response(Ok(Transcript {
        text: words.to_owned(),
        ..Default::default()
    }));
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    c.stop_dictation().unwrap().entry.expect("saved").id
}

/// The smallest value a schema accepts.
fn sample(rule: &Value, root: &Value) -> Value {
    if let Some(name) = rule["$ref"].as_str().and_then(|r| r.rsplit('/').next()) {
        return sample(&root["$defs"][name], root);
    }
    if let Some(choice) = rule["enum"].get(0) {
        return choice.clone();
    }
    match rule["type"].as_str() {
        Some("string") => json!("x"),
        Some("integer" | "number") => rule.get("minimum").cloned().unwrap_or(json!(1)),
        Some("boolean") => json!(false),
        Some("array") => json!([sample(&rule["items"], root)]),
        Some("object") => {
            let mut out = json!({});
            for key in rule["required"].as_array().into_iter().flatten() {
                let key = key.as_str().unwrap();
                out[key] = sample(&rule["properties"][key], root);
            }
            out
        }
        _ => Value::Null,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_listed_tool_is_implemented() {
    let (c, _h) = app();
    for tool in app_tools() {
        let args = sample(&tool.input_schema, &tool.input_schema);
        if let Err(err) = call(&c, &tool.name, args) {
            assert!(
                !err.contains("Unknown tool") && !err.contains("argument"),
                "{}: {err}",
                tool.name
            );
        }
    }
    if let Some(id) = c.meeting_engine().active_meeting_id() {
        c.stop_meeting(&id).await.unwrap();
    }
}

#[test]
fn notes_and_digests_accept_references_and_need_their_switch() {
    let (c, h) = app();
    let id = dictate(&c, &h, "ship the release on friday");
    dictate(&c, &h, "second one");
    let note = json!({
        "record_kind": "transcription", "record_id": "R-001",
        "summary": "Release plan", "tags": ["work"],
    });
    assert!(call(&c, "set_record_annotation", note.clone()).is_err());
    allow(&c, json!({"mcp_manage_annotations": true}));
    ok(&c, "set_record_annotation", note);
    // Merging keeps what the second call leaves out.
    ok(
        &c,
        "set_record_annotation",
        json!({"record_kind": "transcription", "record_id": id, "tags": ["urgent"]}),
    );
    let list = ok(&c, "list_annotations", json!({"tag": "work"}));
    assert_eq!(list["annotations"][0]["summary"], "Release plan");
    assert_eq!(
        ok(&c, "list_tags", json!({}))["tags"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let digest = ok(&c, "get_history_digest", json!({"max_chars_per_item": 100}));
    assert_eq!(digest["items"][0]["ref"], "R-002");
    assert_eq!(digest["items"][1]["text"], "ship the release on friday");
    let fresh = ok(&c, "get_history_digest", json!({"only_unannotated": true}));
    assert_eq!(fresh["count"], 1);
    assert!(call(&c, "get_history_digest", json!({"since": "2026-01-01"})).is_err());

    // One item without permission stops the whole batch.
    let batch = json!({"items": [
        {"record_kind": "transcription", "record_id": "R-002", "notes": "n"},
        {"record_kind": "transcription", "record_id": "R-001", "title": "New"},
    ]});
    assert!(call(&c, "organize_records", batch.clone()).is_err());
    assert_eq!(
        ok(&c, "get_history_digest", json!({"only_unannotated": true}))["count"],
        1
    );
    allow(&c, json!({"mcp_retitle_transcriptions": true}));
    ok(&c, "organize_records", batch);
    let rows = c.query_history(UiHistoryQuery::default()).unwrap();
    assert!(rows.iter().any(|r| r.title == "New"));
}

#[test]
fn personalization_can_be_seeded_checked_and_undone() {
    let (c, _h) = app();
    let words = json!({"terms": [
        {"term": "Anthropic", "heard": ["an tropic"], "starred": true},
        {"term": "Tauri"},
    ]});
    let mut trial = words.clone();
    trial["dry_run"] = json!(true);
    assert_eq!(
        ok(&c, "bulk_add_dictionary_terms", trial)["added"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(ok(&c, "list_dictionary", json!({}))["terms"], json!([]));
    ok(&c, "bulk_add_dictionary_terms", words.clone());
    assert_eq!(c.list_dictionary().unwrap().len(), 2);
    let again = ok(&c, "bulk_add_dictionary_terms", words);
    assert_eq!(again["skipped"].as_array().unwrap().len(), 2);
    let terms = ok(&c, "list_dictionary", json!({}))["terms"].clone();
    assert_eq!(terms.as_array().unwrap().len(), 2);
    assert!(terms.as_array().unwrap().iter().any(|t| {
        t["term"] == "Anthropic" && t["heard"] == json!(["an tropic"]) && t["starred"] == true
    }));
    let more = json!({"terms":[
        {"term":"Anthropic","heard":["an thropic","an tropic"]},
        {"term":"Anthropic","heard":["an thropic"]}
    ]});
    let result = ok(&c, "bulk_add_dictionary_terms", more);
    assert_eq!(
        result["updated"][0]["heard"],
        json!(["an tropic", "an thropic"])
    );
    assert_eq!(result["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(c.list_dictionary().unwrap().len(), 2);
    ok(
        &c,
        "remove_dictionary_term",
        json!({"term_or_id": "anthropic"}),
    );
    assert!(
        call(
            &c,
            "remove_dictionary_term",
            json!({"term_or_id": "anthropic"})
        )
        .is_err()
    );

    ok(
        &c,
        "bulk_upsert_snippets",
        json!({"snippets": [{"trigger": "my address", "text": "1 Main St"}]}),
    );
    let kept = ok(
        &c,
        "bulk_upsert_snippets",
        json!({"snippets": [{"trigger": "my address", "text": "other"}]}),
    );
    assert_eq!(kept["skipped"].as_array().unwrap().len(), 1);

    assert_eq!(
        ok(
            &c,
            "add_cleanup_rule",
            json!({"rule": "Use  metric units."})
        )["added"],
        true
    );
    assert_eq!(
        ok(&c, "add_cleanup_rule", json!({"rule": "use metric units."}))["duplicate"],
        true
    );
    ok(
        &c,
        "update_cleanup_rule",
        json!({"index": 0, "rule": "Use SI units."}),
    );
    assert!(
        call(
            &c,
            "remove_cleanup_rule",
            json!({"index": 0, "rule": "Another"})
        )
        .is_err()
    );
    ok(&c, "remove_cleanup_rule", json!({"rule": "Use SI units."}));

    ok(
        &c,
        "set_app_style_tone",
        json!({"category": "work", "tone": "casual"}),
    );
    ok(
        &c,
        "set_app_style_override",
        json!({"match": "Trail Log", "category": "personal"}),
    );
    let styles = ok(&c, "get_app_styles", json!({}));
    assert_eq!(styles["tones"]["work"], "casual");
    assert_eq!(styles["overrides"][0]["match"], "Trail Log");
    ok(
        &c,
        "set_quick_record_profile",
        json!({"profile_id": "email"}),
    );
    assert_eq!(
        ok(&c, "set_active_language", json!({"code": "fr"}))["active"],
        "fr"
    );
    let languages = ok(&c, "list_languages", json!({}));
    assert_eq!(languages["choices"], json!(["en", "fr"]));
    assert_eq!(languages["current"], "fr");
    assert_eq!(languages["engine_language"], "en");
    assert!(call(&c, "set_active_language", json!({"code": "xx"})).is_err());
    assert!(call(&c, "set_active_language", json!({"code": "de"})).is_err());
    let cleared = ok(&c, "set_active_language", json!({"code": ""}));
    assert_eq!(cleared["current"], "en");
    assert_eq!(cleared["active_override"], Value::Null);
    assert_eq!(cleared["choices"], languages["choices"]);
    let summary = ok(&c, "get_personalization_summary", json!({}));
    assert_eq!(summary["snippets"]["count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_meeting_can_be_run_and_edited_and_agents_stay_within_their_rules() {
    let (c, _h) = app();
    let started = ok(
        &c,
        "start_meeting",
        json!({"title": "Planning", "intent": "Decide the date"}),
    );
    assert_eq!(started["title"], "Planning");
    assert_eq!(ok(&c, "get_meeting_live_state", json!({}))["ref"], "M-001");
    let added = ok(
        &c,
        "manage_meeting_card_item",
        json!({"action": "add", "card": "decisions", "text": "Ship on Friday"}),
    );
    let seq = added["seq"].as_u64().unwrap();
    let decisions = || {
        ok(&c, "get_meeting_dashboard_state", json!({}))["state"]["cards"]["decisions"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(decisions(), 1);
    ok(&c, "undo_live_meeting_action", json!({"event_seq": seq}));
    assert_eq!(decisions(), 0);
    ok(
        &c,
        "manage_meeting_question",
        json!({"action": "ask", "text": "Who tests it?"}),
    );
    ok(
        &c,
        "update_live_meeting",
        json!({"title": "Release planning"}),
    );
    ok(&c, "pause_meeting", json!({}));
    ok(&c, "resume_meeting", json!({}));

    let patched = ok(
        &c,
        "patch_meeting_state",
        json!({"ops": [{"op": "set_topic", "text": "Testing"}], "agent_name": "helper"}),
    );
    // An agent has to say which words support what it writes.
    assert_eq!(patched["results"][0]["reason"], "missing_evidence");
    let err = call(
        &c,
        "patch_meeting_state",
        json!({"ops": [{"op": "set_cloud_enabled", "enabled": true}]}),
    )
    .unwrap_err();
    assert!(err.contains("set_cloud_enabled"), "{err}");

    ok(&c, "end_meeting", json!({}));
    for _ in 0..300 {
        if !c.meeting_engine().is_active() && c.meeting_engine().active_meeting_id().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let report = ok(
        &c,
        "submit_meeting_custom_report",
        json!({"meeting_id": "M-001", "markdown": "# Notes", "title": "Summary"}),
    );
    assert_eq!(report["report"]["status"], "ready");
    let done = ok(
        &c,
        "complete_meeting_finalization",
        json!({"meeting_id": "latest"}),
    );
    assert_eq!(done["status"], "completed");
}

#[test]
fn walkthroughs_need_permission_to_read_and_can_be_controlled() {
    let (c, _h) = app();
    let started = ok(&c, "start_walkthrough", json!({"snap_mode": "screen"}));
    assert_eq!(started["ref"], "W-001");
    ok(&c, "snap_walkthrough", json!({}));
    ok(&c, "snap_walkthrough", json!({}));
    ok(
        &c,
        "edit_walkthrough_shots",
        json!({"action": "move", "number": 2, "step": -1}),
    );
    assert!(
        call(
            &c,
            "edit_walkthrough_shots",
            json!({"action": "move", "number": 1, "step": -1})
        )
        .is_err()
    );
    assert_eq!(
        ok(
            &c,
            "edit_walkthrough_shots",
            json!({"action": "remove", "number": 1})
        )["shots"],
        1
    );
    assert!(call(&c, "get_walkthrough", json!({"ref": "W-001"})).is_err());
    allow(&c, json!({"api_read_walkthroughs": true}));
    let read = ok(
        &c,
        "get_walkthrough",
        json!({"ref": "#1", "include_images": true}),
    );
    assert_eq!(read["images"].as_array().unwrap().len(), 1);
    let id = started["id"].as_str().unwrap();
    let mut detail = c.get_walkthrough_detail(id).unwrap();
    detail.shots[0].included = false;
    c.update_walkthrough(
        id,
        json!({"shots":detail.shots,"trailingNarration":"Last words"}),
    )
    .unwrap();
    let hidden = ok(
        &c,
        "get_walkthrough",
        json!({"ref":"W-001","include_images":true}),
    );
    assert_eq!(hidden["images"], json!([]));
    assert_eq!(hidden["shots"], 0);
    assert_eq!(hidden["sections"][1]["text"], "Last words");
    ok(&c, "cancel_walkthrough", json!({}));
    assert!(call(&c, "snap_walkthrough", json!({})).is_err());
}

#[test]
fn downloads_and_files_are_refused_without_the_users_consent() {
    let (c, _h) = app();
    let err = call(&c, "download_model", json!({"model_name": "parakeet-v3"})).unwrap_err();
    assert!(err.contains("Settings"), "{err}");
    assert!(call(&c, "transcribe_audio_file", json!({"path": "relative.wav"})).is_err());
    assert!(call(&c, "select_audio_device", json!({"name": "No such mic"})).is_err());
}
