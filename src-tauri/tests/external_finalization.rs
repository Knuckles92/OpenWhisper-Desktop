//! The same fake microphone and real loopback dashboard used by meeting lifecycle tests.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::{controller::AppController, mcp_app_tools, servers::ServerPortOverrides};
use ow_engine::{Transcript, TranscriptSegment};
use ow_meeting::capture::{AudioChannel, AudioFrame};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

fn app() -> (Arc<AppController>, TestHarness) {
    let mut h = build_harness(vec![]);
    let spare = build_harness(vec![]).controller;
    let ctrl = Arc::new(std::mem::replace(&mut h.controller, spare));
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        meeting_dashboard_port: Some(0),
        ..Default::default()
    });
    ctrl.patch_core_settings(
        json!({
            "meeting_end_redecode": false,
            "meeting_end_polish": false,
            "meeting_end_report": true,
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    h.speech.set_responder(|_, _| {
        Ok(Transcript {
            text: "Ship on Friday".into(),
            segments: vec![TranscriptSegment {
                start_s: 0.0,
                end_s: 1.0,
                text: "Ship on Friday".into(),
            }],
            ..Default::default()
        })
    });
    (ctrl, h)
}

fn tool(ctrl: &Arc<AppController>, name: &str, args: Value) -> Result<Value, String> {
    let def = ow_automation::mcp::app_tools::find_app_tool(name).unwrap();
    let args = ow_automation::mcp::app_tools::check_arguments(def, &args)?;
    mcp_app_tools::call(ctrl, name, &args).map_err(|e| e.to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn explicit_browser_sharing_restarts_with_capture_but_archive_links_do_not() {
    let (ctrl, _h) = app();
    ctrl.set_server_enabled("meeting_dashboard", true)
        .await
        .unwrap();
    assert!(
        ctrl.core_settings_snapshot()
            .meetings
            .meeting_web_ui_enabled
    );
    ctrl.servers().stop_all_sync();
    let idle = ctrl.get_server_statuses().meeting_dashboard;
    assert!(idle.auto_start && !idle.running);
    let first = ctrl
        .start_desktop_meeting("Browser".into(), false)
        .await
        .unwrap();
    let dashboard = ctrl.get_server_statuses().meeting_dashboard;
    assert!(dashboard.running && dashboard.auto_start);
    assert!(dashboard.host_url.unwrap().starts_with("http://127.0.0.1:"));
    ctrl.stop_meeting(&first.id).await.unwrap();
    ctrl.set_server_enabled("meeting_dashboard", false)
        .await
        .unwrap();
    assert!(
        !ctrl
            .core_settings_snapshot()
            .meetings
            .meeting_web_ui_enabled
    );
    ctrl.open_meeting_dashboard(&first.id).await.unwrap();
    let temporary = ctrl.get_server_statuses().meeting_dashboard;
    assert!(temporary.running && !temporary.auto_start);
    let private = ctrl
        .start_desktop_meeting("Private".into(), false)
        .await
        .unwrap();
    assert!(!ctrl.get_server_statuses().meeting_dashboard.running);
    ctrl.stop_meeting(&private.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn note_requests_report_counts_and_are_closed_at_end() {
    let (ctrl, _h) = app();
    let meeting = ctrl
        .start_meeting_session("Notes".into(), false, false, Some(true))
        .await
        .unwrap();
    let notes = ctrl.meeting_engine().external_notes().unwrap();
    let pending = {
        let c = Arc::clone(&ctrl);
        tokio::task::spawn_blocking(move || {
            tool(
                &c,
                "request_meeting_note_adjustment",
                json!({
                    "text":"Keep the date", "wait":true, "timeout_s":5
                }),
            )
        })
    };
    let request_id = timeout(Duration::from_secs(3), async {
        loop {
            let request = notes.status()["pending_note_requests"][0].clone();
            if request["text"] == "Keep the date" {
                break request["request_id"].clone();
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tool(
        &ctrl,
        "complete_meeting_note_adjustment",
        json!({
            "request_id":request_id,"applied":3,
        }),
    )
    .unwrap();
    let reply = pending.await.unwrap().unwrap();
    assert_eq!(reply["status"], "completed");
    assert_eq!(reply["applied"], 3);
    let queued = tool(
        &ctrl,
        "request_meeting_note_adjustment",
        json!({"text":"Check owners","wait":false}),
    )
    .unwrap();
    assert_eq!(queued["status"], "queued");
    assert_eq!(
        notes.status()["pending_note_requests"][0]["text"],
        "Check owners"
    );
    ctrl.stop_meeting(&meeting.id).await.unwrap();
    assert_eq!(notes.status()["pending_note_requests"], json!([]));
}

#[test]
fn choosing_own_agent_keeps_the_previous_builtin_and_its_model() {
    let (ctrl, _h) = app();
    ctrl.patch_core_settings(
        json!({
            "meeting_agent_core":"codex","meeting_agent_models":{"codex":"saved-model"}
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    ctrl.patch_core_settings(json!({"meeting_agent_core":"none"}).as_object().unwrap())
        .unwrap();
    let settings = ctrl.core_settings_snapshot();
    assert_eq!(settings.meetings.meeting_agent_core, "none");
    assert_eq!(settings.meetings.meeting_builtin_agent_last, "codex");
    assert!(ctrl.get_settings().meeting_builtin_available);
    let restored = ow_meeting::consent::notes_destination(&settings);
    assert_eq!(restored.provider_id, "codex");
    assert_eq!(restored.model, "saved-model");
    let mut imported = settings;
    imported.meetings.meeting_builtin_agent_last = String::new();
    assert!(imported.meetings.builtin_note_taker().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_remembered_provider_requires_setup_before_enabling_builtin_notes() {
    let mut settings = ow_core::AppSettings::default();
    settings.meetings.meeting_agent_core = "none".into();
    let (audio, _input) = ow_audio::FakeAudioBackend::manual(16_000, 1);
    let h = common::with_initial_settings(
        tempfile::tempdir().unwrap(),
        vec![],
        false,
        audio,
        None,
        settings,
    );
    let ctrl = Arc::new(h.controller);
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        meeting_dashboard_port: Some(0),
        ..Default::default()
    });
    assert!(!ctrl.get_settings().meeting_builtin_available);
    assert!(
        ctrl.start_desktop_meeting("No provider".into(), true)
            .await
            .is_err()
    );
    let live = ctrl
        .start_desktop_meeting("Transcript".into(), false)
        .await
        .unwrap();
    let err = ctrl
        .set_meeting_insights_enabled(&live.id, true)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Meeting Intelligence settings"));
    let links = ctrl.open_meeting_dashboard(&live.id).await.unwrap();
    let host = reqwest::Url::parse(&links.host_url).unwrap();
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(format!(
            "{}/api/meeting/cloud?token={}",
            host.origin().ascii_serialization(),
            host.path().strip_prefix("/m/").unwrap()
        ))
        .json(&json!({"enabled":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    assert!(
        !ctrl
            .meeting_engine()
            .active_store()
            .unwrap()
            .snapshot()
            .cloud_enabled
    );
    ctrl.stop_meeting(&live.id).await.unwrap();
}

async fn start(ctrl: &Arc<AppController>, h: &TestHarness) -> String {
    let meeting = ctrl
        .start_meeting_session("Planning".into(), false, false, Some(true))
        .await
        .unwrap();
    assert!(h.meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.3; 48_000],
        start_s: 0.0,
        end_s: 3.0,
    }));
    meeting.id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn assistants_receive_human_edits_undo_and_the_replaced_transcript_without_a_dashboard() {
    use ow_meeting::state::ActorType;
    let (ctrl, h) = app();
    ctrl.patch_core_settings(json!({"meeting_end_redecode":true}).as_object().unwrap())
        .unwrap();
    let id = start(&ctrl, &h).await;
    let engine = ctrl.meeting_engine();
    let apply = |actor, op| {
        engine
            .apply_client_action(actor, None, op)
            .unwrap()
            .remove(0)
    };
    let guest = apply(
        ActorType::Guest,
        json!({"op":"add_item","card":"user_notes","text":"Name is Maia"}),
    );
    assert!(engine.undo(guest.seq.unwrap(), None).unwrap().ok);
    assert!(
        !apply(
            ActorType::Guest,
            json!({"op":"set_meeting_intent","text":"Change the brief"})
        )
        .ok
    );
    assert!(
        apply(
            ActorType::Host,
            json!({"op":"set_meeting_intent","text":"Track decisions"})
        )
        .ok
    );
    ctrl.stop_meeting(&id).await.unwrap();
    let events = h.emitter.events();
    let select = |kind| {
        events
            .iter()
            .filter(|(_, event)| event["type"] == kind && event["data"]["meeting_id"] == id)
            .map(|(_, event)| &event["data"])
            .collect::<Vec<_>>()
    };
    let guidance = select("meeting.human_guidance");
    assert_eq!(guidance.len(), 3);
    assert_eq!(guidance[0]["item_id"], guest.target_id.unwrap());
    assert_eq!(guidance[0]["entity"], "user_notes");
    assert_eq!(guidance[0]["text"], "Name is Maia");
    assert_eq!(guidance[1]["kind"], "undo");
    assert_eq!(guidance[2]["kind"], "intent");
    assert_eq!(guidance[2]["text"], "Track decisions");
    let replaced = select("meeting.redecoded");
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0]["segment_count"], 1);
    assert!(replaced[0]["removed_count"].is_u64());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_connected_assistant_can_finish_and_the_host_can_skip() {
    let (ctrl, h) = app();
    for skip in [false, true] {
        let id = start(&ctrl, &h).await;
        let links = ctrl.open_meeting_dashboard(&id).await.unwrap();
        let guest = reqwest::Url::parse(&links.guest_url).unwrap();
        let url = format!(
            "{}/api/meeting/notes/request?token={}",
            guest.origin().ascii_serialization(),
            guest.path().strip_prefix("/m/").unwrap()
        );
        let request = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
            .post(url)
            .json(&json!({"text":"Move the decision up"}));
        let sent = tokio::spawn(request.send());
        let request_id = timeout(Duration::from_secs(5), async {
            loop {
                if let Some((_, event)) = h.emitter.events().into_iter().find(|(_, event)| {
                    event["type"] == "meeting.note_adjustment_requested"
                        && event["data"]["meeting_id"] == id
                }) {
                    break event["data"]["request_id"].clone();
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tool(
            &ctrl,
            "complete_meeting_note_adjustment",
            json!({
                "meeting_id":id, "request_id":request_id, "applied":2
            }),
        )
        .unwrap();
        let feedback = sent.await.unwrap().unwrap().json::<Value>().await.unwrap();
        assert_eq!(
            feedback,
            json!({"ok":true,"applied":2,"rejected":0,"error":null})
        );
        let activity = tool(
            &ctrl,
            "report_meeting_agent_activity",
            json!({
                "meeting_id": id, "label": "Writing the plan", "kind": "writing",
                "pass_kind": "notes", "agent_name": "Scribe"
            }),
        )
        .unwrap();
        assert_eq!(activity["activity"]["pass_kind"], "notes");
        assert!(
            ctrl.meeting_engine()
                .recent_agent_activity()
                .iter()
                .any(|tick| tick.label == "Writing the plan")
        );
        let context = || tool(&ctrl, "get_meeting_intelligence_context", json!({})).unwrap();
        assert_eq!(context()["external_agent"]["connected"], true);
        assert!(
            tool(
                &ctrl,
                "complete_meeting_finalization",
                json!({"meeting_id":id})
            )
            .is_err()
        );
        let ending = {
            let c = Arc::clone(&ctrl);
            let id = id.clone();
            tokio::spawn(async move { c.stop_meeting(&id).await.unwrap().unwrap() })
        };
        timeout(Duration::from_secs(10), async {
            while !h.emitter.events().iter().any(|(_, e)| {
                e["type"] == "meeting.finalization_ready"
                    && e["data"]["meeting_id"] == id
                    && e["data"]["want_polish"] == false
                    && e["data"]["want_report"] == true
                    && e["data"]["redecoded"] == false
                    && e["data"]["timeout_s"] == 300.0
            }) {
                assert!(!ending.is_finished(), "missing wait for agent");
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let waiting = context();
        assert_eq!(waiting["external_agent"]["agent_name"], "Scribe");
        assert_eq!(waiting["policy"]["max_open_questions"], 7);
        assert_eq!(waiting["transcript"]["new_segments"][0]["speaker"], "Me");
        assert_eq!(waiting["external_agent"]["awaiting_finalization"], true);
        assert_eq!(waiting["dashboard"]["finalization"]["can_skip"], true);
        assert_eq!(waiting["transcript"]["total_segments"], 1);
        let evidence = json!([waiting["transcript"]["new_segments"][0]["id"]]);
        let response = tool(&ctrl, "patch_meeting_state", json!({
            "meeting_id": id, "pass_kind": "notes", "ops": [
                {"op": "set_topic", "text":"Outside the notes pass", "evidence":evidence},
                {"op":"add_item", "card":"live_notes", "text":"Friday delivery", "evidence":evidence},
                {"op":"add_item", "card":"live_notes", "text":"Unknown source", "evidence":["sg_unknown"]},
            ]
        })).unwrap();
        assert_eq!(response["applied"], 1);
        assert!(response["results"][1]["target_id"].is_string());
        assert!(response["results"][1]["seq"].is_u64());
        assert_eq!(response["results"][0]["reason"], "notes_only");
        assert_eq!(response["results"][2]["reason"], "unknown_evidence");
        let updated = context();
        assert_eq!(
            updated["dashboard"]["cards"]["live_notes"][0]["data"]["start_s"],
            0.0
        );
        assert_eq!(updated["dashboard"]["topic"]["current"], "");
        if skip {
            let http = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let post = |url: &str| {
                let url = reqwest::Url::parse(url).unwrap();
                let token = url.path().strip_prefix("/m/").unwrap();
                let base = url.origin().ascii_serialization();
                http.post(format!(
                    "{base}/api/meeting/finalization/skip?token={token}"
                ))
                .send()
            };
            assert_eq!(post(&links.guest_url).await.unwrap().status(), 403);
            assert_eq!(context()["external_agent"]["awaiting_finalization"], true);
            let response = post(&links.host_url)
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            assert_eq!(response, json!({"ok": true, "skipped": true}));
        } else {
            let done = tool(
                &ctrl,
                "complete_meeting_finalization",
                json!({
                    "meeting_id": id, "message": "Report approved",
                }),
            )
            .unwrap();
            assert_eq!(done["mode"], "live_finalization");
        }
        let saved = timeout(Duration::from_secs(10), ending)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.status, "completed");
        let doc = saved.finalization.unwrap();
        assert!(!doc.can_skip);
        assert_eq!(doc.summary_stats.unwrap().words, 3);
        let step = doc
            .steps
            .iter()
            .find(|s| s.key == "cleanup_report")
            .unwrap();
        assert_eq!(step.status, if skip { "skipped" } else { "done" });
        if !skip {
            assert_eq!(step.detail, "Report approved");
        }
        assert_eq!(
            ctrl.meetings_repo().list_segments(&id).unwrap()[0].text,
            "Ship on Friday"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_intelligence_changes_do_not_subscribe_a_different_live_meeting() {
    let (ctrl, h) = app();
    let saved_id = start(&ctrl, &h).await;
    timeout(Duration::from_secs(10), ctrl.stop_meeting(&saved_id))
        .await
        .unwrap()
        .unwrap();
    let id = start(&ctrl, &h).await;
    let args = json!({"meeting_id":saved_id});
    let saved = tool(&ctrl, "get_meeting_intelligence_context", args.clone()).unwrap();
    assert_eq!(saved["external_agent"], json!({}));
    assert!(
        tool(
            &ctrl,
            "report_meeting_agent_activity",
            json!({
                "meeting_id":saved_id, "label":"Saved meeting",
            })
        )
        .is_err()
    );
    let done = tool(&ctrl, "complete_meeting_finalization", args).unwrap();
    assert_eq!(done["mode"], "saved_meeting");
    assert_eq!(done["status"], "completed");
    assert_eq!(done["summary_stats"]["words"], 3);
    let live = ctrl.meeting_engine().external_notes_for(&id).unwrap();
    assert_eq!(live.status()["connected"], false);
    timeout(Duration::from_secs(10), ctrl.stop_meeting(&id))
        .await
        .unwrap()
        .unwrap();
}
