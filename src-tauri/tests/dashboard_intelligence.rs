//! Archived meeting intelligence on the desktop's actual loopback router.
//! No live meeting, recording, external service, or OS credential store.
mod common;

use std::sync::Arc;
use std::time::Duration;

use common::build_harness;
use openwhisper_app_lib::controller::{AppController, UiAppSettingsPatch};
use openwhisper_app_lib::servers::ServerPortOverrides;
use ow_ai::llm::protocol::TextResult;
use ow_db::meetings::{NewMeeting, NewMeetingSegment};
use reqwest::{Client, Url};
use serde_json::{Value, json};

fn patch(ctrl: &AppController, settings: Value) {
    ctrl.patch_core_settings(settings.as_object().unwrap())
        .unwrap();
}

fn archive(ctrl: &AppController, id: &str, text: &str) {
    let repo = ctrl.meetings_repo();
    repo.create(NewMeeting {
        id: Some(id.into()),
        title: "Saved meeting".into(),
        status: Some("ended".into()),
        agent_provider: Some("ollama".into()),
        agent_model: Some("saved-model".into()),
        state_json: Some(
            json!({
                "meeting_id":id, "status":"ended", "cloud_enabled":true,
                "runtime":{"insight_review_sensitivity":"normal"}
            })
            .to_string(),
        ),
        ..Default::default()
    })
    .unwrap();
    repo.add_segment(NewMeetingSegment {
        meeting_id: id.into(),
        seq: 1,
        text: text.into(),
        channel: Some("mic".into()),
        start_ms: 0,
        end_ms: 1000,
        ..Default::default()
    })
    .unwrap();
}

async fn dashboard(ctrl: &Arc<AppController>) -> (Client, Url) {
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        meeting_dashboard_port: Some(0),
        ..Default::default()
    });
    archive(ctrl, "saved", "Roadmap for this quarter");
    ctrl.update_settings(UiAppSettingsPatch {
        meeting_llm_provider: Some("ollama".into()),
        meeting_llm_model: Some("live-model".into()),
        ..Default::default()
    })
    .unwrap();
    assert!(ctrl.meeting_engine().active_meeting_id().is_none());
    let links = ctrl.open_meeting_dashboard("saved").await.unwrap();
    let host = Url::parse(&links.host_url).unwrap();
    assert_eq!(host.host_str(), Some("127.0.0.1"));
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    (client, host)
}

fn endpoint(host: &Url, path: &str) -> Url {
    let mut url = host.join(path).unwrap();
    url.query_pairs_mut()
        .append_pair("token", host.path().strip_prefix("/m/").unwrap());
    url
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_rechecks_review_and_semantic_permissions_and_model_on_one_listener() {
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let (client, host) = dashboard(&ctrl).await;
    let search = || async {
        let result = client
            .get(endpoint(&host, "/api/search?q=roadmap&mode=semantic"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert!(!result["hits"].as_array().unwrap().is_empty(), "{result}");
        result["used_semantic"].as_bool().unwrap()
    };
    let review = || async {
        client
            .post(endpoint(&host, "/api/meetings/saved/review"))
            .json(&json!({"op":"start"}))
            .send()
            .await
            .unwrap()
            .status()
    };
    assert!(!search().await);
    assert_eq!(review().await, 409);
    patch(
        &ctrl,
        json!({
            "typesafe_enabled":true, "typesafe_provider":"text_model",
            "typesafe_text_model":"meeting", "meeting_insight_review":true,
            "meeting_insight_review_consent":"typesafe-text-v1"
        }),
    );
    assert!(!search().await);
    assert_eq!(review().await, 200);
    patch(
        &ctrl,
        json!({"meeting_insight_review":false, "typesafe_semantic_search_enabled":true}),
    );
    assert_eq!(review().await, 409);
    let before = h.llm.recorded_requests().len();
    h.llm.push_text_reply(r#"{"p0":0.8}"#);
    assert!(search().await);
    let requests = h.llm.recorded_requests();
    assert!(requests.len() > before);
    assert_eq!(requests.last().unwrap().model, "live-model");
    for provider in ["openai", "remote_host"] {
        patch(
            &ctrl,
            json!({"typesafe_provider":provider, "meeting_insight_review":true,
            "meeting_insight_review_consent":"typesafe-text-v1"}),
        );
        assert!(!search().await);
        assert_eq!(review().await, 409);
    }
    patch(
        &ctrl,
        json!({"typesafe_provider":"text_model", "typesafe_enabled":false}),
    );
    assert!(!search().await);
    assert_eq!(review().await, 409);
    assert_eq!(h.llm.recorded_requests().len(), requests.len());
    ctrl.servers().stop_all_sync();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_meeting_questions_never_rank_another_meeting_or_retry_rejected_hits() {
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let _links = dashboard(&ctrl).await;
    archive(&ctrl, "earlier", "Roadmap baseline from last year");
    patch(
        &ctrl,
        json!({
            "typesafe_enabled":true, "typesafe_provider":"text_model",
            "typesafe_text_model":"meeting", "typesafe_semantic_search_enabled":true
        }),
    );
    h.llm.push_text_reply(r#"{"p0":0.1}"#);
    let rejected = ctrl
        .ask_meeting_question("saved", "roadmap".into())
        .await
        .unwrap();
    assert!(rejected.citations.is_empty());
    let requests = h.llm.recorded_requests();
    assert_eq!(requests.len(), 1);
    let model_input = json!(requests[0].messages).to_string();
    assert!(model_input.contains("this quarter"));
    assert!(!model_input.contains("last year"));

    // A missing answer from the local model must keep the lexical fallback.
    let fallback = ctrl
        .ask_meeting_question("saved", "roadmap".into())
        .await
        .unwrap();
    assert_eq!(fallback.citations.len(), 1);
    assert_eq!(h.llm.recorded_requests().len(), 2);
    ctrl.servers().stop_all_sync();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archived_reinsights_follow_saved_model_and_current_recall_opt_in() {
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let (client, host) = dashboard(&ctrl).await;
    archive(&ctrl, "earlier", "Roadmap baseline from last year");
    for recall in [true, false] {
        ctrl.update_settings(UiAppSettingsPatch {
            meeting_past_recall_enabled: Some(recall),
            ..Default::default()
        })
        .unwrap();
        let before = h.llm.recorded_requests().len();
        let call = json!({"id":"recall", "type":"function", "function":{
            "name":"search_past_meetings", "arguments":r#"{"query":"roadmap"}"#
        }});
        h.llm.push_stream(
            vec![],
            Ok(TextResult {
                text: String::new(),
                tool_calls: vec![serde_json::from_value(call.clone()).unwrap()],
                assistant_message: json!({"role":"assistant","content":"","tool_calls":[call]}),
                usage: None,
                finish_reason: "tool_calls".into(),
            }),
        );
        h.llm.push_stream(
            vec![],
            Ok(TextResult {
                text: "Done".into(),
                tool_calls: vec![],
                assistant_message: json!({"role":"assistant","content":"Done"}),
                usage: None,
                finish_reason: "stop".into(),
            }),
        );
        let response = client
            .post(endpoint(&host, "/api/meetings/saved/reinsights"))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let outcome = response.json::<Value>().await.unwrap();
        assert_eq!(status, 200, "{outcome}");
        assert_eq!(outcome["ok"], true, "{outcome}");
        let requests = h.llm.recorded_requests();
        assert_eq!(requests.len(), before + 2);
        let last = requests.last().unwrap();
        assert_eq!(last.model, "saved-model");
        let tool =
            last.messages.iter().find(|m| m["role"] == "tool").unwrap()["content"].to_string();
        assert_eq!(tool.contains("baseline from last year"), recall, "{tool}");
        assert!(!tool.contains("this quarter"), "{tool}");
        assert_eq!(tool.contains("turned off"), !recall, "{tool}");
    }
    assert!(ctrl.meeting_engine().active_meeting_id().is_none());
    ctrl.servers().stop_all_sync();
}
