//! Meeting notes taken on a paired computer.
//!
//! The host runs its own note taker on a copy of the meeting that lives only for that pass, and
//! sends back the changes it accepted. The other computer applies them to its own meeting, where
//! its checks, history and the user's own edits still decide. Neither side reads the other's past
//! meetings or knowledge folder. Follows `meeting_host.py` and `meeting_client.py`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ow_ai::error::CancelToken;
use ow_ai::llm::protocol::LlmUsage;
use serde_json::{Map, Value, json};

use super::charter::{ActivityTick, ReportView, copilot_system_prompt};
use super::loop_runner::{AgentPassResult, CheckpointPayload, MeetingAgentCore};
use super::tools::{DisabledReadSources, MeetingToolHost, StoreToolHost, ToolCallResult};
use crate::error::{MeetingError, MeetingResult};
use crate::state::{CardItem, MeetingState, MeetingStateStore, StoredSegment};

type OnActivity = Arc<dyn Fn(ActivityTick) + Send + Sync>;

/// Applies a note taker's changes to a throwaway copy of the meeting and lists the accepted ones.
struct RecordingToolHost {
    inner: StoreToolHost,
    accepted: Mutex<Vec<Value>>,
}

impl MeetingToolHost for RecordingToolHost {
    fn writes_allowed(&self) -> bool {
        self.inner.writes_allowed()
    }

    fn revoke(&self) {
        self.inner.revoke();
    }

    fn execute_tool(&self, name: &str, arguments: &Value) -> ToolCallResult {
        let done = self.inner.execute_tool(name, arguments);
        let mut accepted = self
            .accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match name {
            "patch_state" => {
                let ops = arguments["ops"].as_array().into_iter().flatten();
                let results = done.payload["results"].as_array().into_iter().flatten();
                for (op, result) in ops.zip(results).filter(|(_, r)| r["ok"] == true) {
                    accepted.push(json!({
                        "kind": "patch",
                        "op": op,
                        "host_target_id": target_id(result),
                    }));
                }
            }
            "ask_question" | "resolve_question" if done.ok => {
                let mut entry = arguments.as_object().cloned().unwrap_or_default();
                entry.insert("kind".into(), json!(name));
                entry.insert("host_target_id".into(), target_id(&done.payload["result"]));
                accepted.push(Value::Object(entry));
            }
            _ => {}
        }
        done
    }
}

/// The ID of what an accepted change made or changed.
fn target_id(result: &Value) -> Value {
    let effect = &result["effect"];
    ["item", "question", "participant"]
        .into_iter()
        .map(|key| &effect[key]["id"])
        .find(|id| id.is_string())
        .cloned()
        .unwrap_or(Value::Null)
}

/// Run one pass for another computer. `request` is its `meeting_agent_turn` body. Returns
/// `{ok, recorded_ops, error, usage}`.
pub async fn run_pass_for_client(
    core: Arc<dyn MeetingAgentCore>,
    request: &Value,
    on_activity: Option<OnActivity>,
) -> Value {
    if let Err(err) = core.initialize().await {
        return json!({ "ok": false, "recorded_ops": [], "error": err.to_string(), "usage": {} });
    }
    let snapshot = state_from_wire(request);
    let new_segments = segments_from_wire(&request["new_segments"]);
    let host = Arc::new(RecordingToolHost {
        inner: StoreToolHost::new(
            Arc::new(copy_of_meeting(request, &snapshot, &new_segments)),
            "agent",
            Arc::new(DisabledReadSources),
        ),
        accepted: Mutex::default(),
    });
    let extra = &request["extra"];
    let views = [
        &extra["report_views"],
        &request["state_snapshot"]["report_views"],
    ]
    .into_iter()
    .find_map(|v| serde_json::from_value::<Vec<ReportView>>(v.clone()).ok())
    .unwrap_or_default();
    let adjustment = [
        &extra["note_adjustment"],
        &request["state_snapshot"]["note_adjustment_request"],
    ]
    .into_iter()
    .find_map(Value::as_str)
    .map(str::to_owned);
    let flag = |key: &str| request[key].as_bool().unwrap_or(false);
    let payload = CheckpointPayload {
        request_id: request["request_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        state_snapshot: snapshot,
        recent_segments: segments_from_wire(
            &request["state_snapshot"]["recent_transcript_context"],
        ),
        new_segments,
        is_polish: flag("is_polish"),
        is_consolidation: flag("is_consolidation"),
        is_note_taker: flag("is_notes"),
        note_adjustment: adjustment,
        report_views: views,
    };
    let done = core
        .run_pass(
            payload,
            Arc::clone(&host) as Arc<dyn MeetingToolHost>,
            on_activity,
        )
        .await;
    core.shutdown();
    let accepted = std::mem::take(
        &mut *host
            .accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    json!({
        "ok": done.ok,
        "recorded_ops": accepted,
        "error": done.error,
        "usage": done.usage,
    })
}

/// The meeting for one pass, holding every line its notes may point to.
#[must_use]
pub fn copy_of_meeting(
    request: &Value,
    snapshot: &MeetingState,
    segments: &[StoredSegment],
) -> MeetingStateStore {
    let store = MeetingStateStore::new(snapshot.clone(), None);
    let mut lines = segments.to_vec();
    let known = request["known_segment_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let cited = snapshot
        .cards
        .values()
        .flatten()
        .flat_map(|item| &item.evidence)
        .chain(snapshot.questions.iter().flat_map(|q| &q.evidence))
        .map(String::as_str);
    let recent = segments_from_wire(&request["state_snapshot"]["recent_transcript_context"]);
    for id in known
        .chain(cited)
        .chain(recent.iter().map(|s| s.id.as_str()))
    {
        if !lines.iter().any(|s| s.id == id) {
            lines.push(blank_segment(id));
        }
    }
    // Without a database behind it, adding lines cannot fail.
    let _ = store.append_segments(lines);
    store
}

fn blank_segment(id: &str) -> StoredSegment {
    StoredSegment {
        id: id.to_owned(),
        seq: 0,
        start_s: 0.0,
        end_s: 0.0,
        text: String::new(),
        channel: "loopback".to_owned(),
        speaker_participant_id: None,
        speaker_label: None,
        speaker_pinned: false,
        speaker_source: String::new(),
    }
}

/// Read transcript lines sent by either OpenWhisper, whose records differ a little.
#[must_use]
pub fn segments_from_wire(raw: &Value) -> Vec<StoredSegment> {
    raw.as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| {
            let id = line["id"].as_str().filter(|id| !id.is_empty())?;
            let text = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| line[*k].as_str())
                    .map(str::to_owned)
            };
            Some(StoredSegment {
                seq: line["seq"].as_i64().unwrap_or(0),
                start_s: line["start_s"].as_f64().unwrap_or(0.0),
                end_s: line["end_s"].as_f64().unwrap_or(0.0),
                text: text(&["text"]).unwrap_or_default(),
                channel: text(&["channel", "source"]).unwrap_or_else(|| "loopback".to_owned()),
                speaker_participant_id: text(&["speaker_participant_id", "participant_id"]),
                speaker_label: text(&["speaker_label", "speaker"]),
                ..blank_segment(id)
            })
        })
        .collect()
}

/// Read a meeting sent by either OpenWhisper. A part this version can't read is left out.
#[must_use]
pub fn state_from_wire(request: &Value) -> MeetingState {
    let sent = &request["state_snapshot"];
    let id = [&request["meeting_id"], &sent["meeting_id"]]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or("remote");
    let mut state = MeetingState::new(id, sent["title"].as_str().unwrap_or_default());
    for (key, value) in sent.as_object().into_iter().flatten() {
        if key == "cards" {
            for (card, items) in value.as_object().into_iter().flatten() {
                let items = items.as_array().into_iter().flatten();
                state.cards.insert(
                    card.clone(),
                    items
                        .filter_map(|i| serde_json::from_value::<CardItem>(i.clone()).ok())
                        .collect(),
                );
            }
            continue;
        }
        let mut value = value.clone();
        if key == "topic" && value.is_object() {
            value = value["current"].take();
        }
        if key == "questions"
            && let Some(all) = value.as_array_mut()
        {
            for question in all.iter_mut().filter(|q| q["created_at"].is_null()) {
                question["created_at"] = question["asked_at"].take();
            }
        }
        let Ok(mut whole) = serde_json::to_value(&state) else {
            continue;
        };
        whole[key.as_str()] = value;
        if let Ok(read) = serde_json::from_value(whole) {
            state = read;
        }
    }
    state.meeting_id = id.to_owned();
    state.ensure_canonical_cards();
    state
}

/// Apply the changes a host accepted to this computer's meeting. IDs the host made up become the
/// ones made here. Returns how many were applied.
pub fn replay_accepted(host: &dyn MeetingToolHost, accepted: &[Value]) -> usize {
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut applied = 0;
    for entry in accepted {
        let kind = entry["kind"].as_str().unwrap_or_default();
        let result = if kind == "patch" {
            let mut op = entry["op"].clone();
            for key in ["id", "question_id", "participant_id"] {
                use_local_id(&mut op, key, &ids);
            }
            if let Some(data) = op.get_mut("data") {
                use_local_id(data, "owner_participant_id", &ids);
            }
            let done = host.execute_tool("patch_state", &json!({ "ops": [op] }));
            done.payload["results"][0].clone()
        } else if matches!(kind, "ask_question" | "resolve_question") {
            let mut arguments = entry.clone();
            use_local_id(&mut arguments, "question_id", &ids);
            host.execute_tool(kind, &arguments).payload["result"].clone()
        } else {
            continue;
        };
        if result["ok"] != true {
            continue;
        }
        applied += 1;
        if let (Some(theirs), Some(ours)) = (
            entry["host_target_id"].as_str(),
            target_id(&result).as_str(),
        ) {
            ids.insert(theirs.to_owned(), ours.to_owned());
        }
    }
    applied
}

fn use_local_id(value: &mut Value, key: &str, ids: &HashMap<String, String>) {
    if let Some(ours) = value[key].as_str().and_then(|id| ids.get(id)) {
        value[key] = json!(ours);
    }
}

/// Sends a pass to the paired computer and brings back `{ok, recorded_ops, error, usage}`.
#[async_trait]
pub trait RemoteNotes: Send + Sync {
    /// Why notes can't be taken there now, if they can't.
    async fn check(&self) -> Result<(), String>;

    async fn run(&self, request: Value, on_activity: Option<OnActivity>) -> Result<Value, String>;
}

/// A note taker that runs on the paired computer.
pub struct RemoteNotesCore {
    host: Arc<dyn RemoteNotes>,
    one_at_a_time: tokio::sync::Mutex<()>,
    cancel: Mutex<CancelToken>,
    online: AtomicBool,
    usage: Mutex<LlmUsage>,
}

impl RemoteNotesCore {
    #[must_use]
    pub fn new(host: Arc<dyn RemoteNotes>) -> Self {
        Self {
            host,
            one_at_a_time: tokio::sync::Mutex::new(()),
            cancel: Mutex::default(),
            online: AtomicBool::new(false),
            usage: Mutex::default(),
        }
    }
}

#[async_trait]
impl MeetingAgentCore for RemoteNotesCore {
    async fn initialize(&self) -> MeetingResult<()> {
        let ready = self.host.check().await.map_err(MeetingError::Agent);
        self.online.store(ready.is_ok(), Ordering::Release);
        ready
    }

    async fn probe_tools(&self) -> MeetingResult<bool> {
        Ok(self.is_online())
    }

    async fn run_pass(
        &self,
        payload: CheckpointPayload,
        tool_host: Arc<dyn MeetingToolHost>,
        on_activity: Option<OnActivity>,
    ) -> AgentPassResult {
        // Taken before the wait, so canceling also stops the passes still in line.
        let cancel = self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let _turn = self.one_at_a_time.lock().await;
        let stopped = || AgentPassResult::failure("canceled", true, LlmUsage::default());
        if cancel.is_cancelled() {
            tool_host.revoke();
            return stopped();
        }
        let done = tokio::select! {
            done = self.host.run(request_body(&payload), on_activity) => done,
            () = cancel.cancelled() => {
                tool_host.revoke();
                return stopped();
            }
        };
        let done = match done {
            Ok(done) => done,
            Err(why) => {
                tool_host.revoke();
                return AgentPassResult::failure(why, false, LlmUsage::default());
            }
        };
        let accepted = done["recorded_ops"].as_array().cloned().unwrap_or_default();
        let applied = replay_accepted(tool_host.as_ref(), &accepted);
        tool_host.revoke();
        let usage = LlmUsage::from_json(&done["usage"]).unwrap_or_default();
        self.usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .merge(&usage);
        if done["ok"] != true {
            let why = done["error"]
                .as_str()
                .unwrap_or("The paired computer failed.");
            return AgentPassResult::failure(why, false, usage);
        }
        AgentPassResult {
            ok: true,
            text: String::new(),
            error: None,
            canceled: false,
            tool_calls: applied,
            turns: 1,
            usage,
        }
    }

    fn cancel(&self) {
        let mut current = self
            .cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *current).cancel();
    }

    fn shutdown(&self) {
        self.online.store(false, Ordering::Release);
        self.cancel();
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    fn total_usage(&self) -> LlmUsage {
        self.usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

fn request_body(payload: &CheckpointPayload) -> Value {
    let mut snapshot = json!(payload.state_snapshot);
    if !payload.recent_segments.is_empty() {
        snapshot["recent_transcript_context"] = json!(payload.recent_segments);
    }
    let mut extra = Map::new();
    if let Some(text) = &payload.note_adjustment {
        extra.insert("note_adjustment".into(), json!(text));
        // Where Python OpenWhisper's prompts look for it.
        snapshot["note_adjustment_request"] = json!(text);
    }
    if !payload.report_views.is_empty() {
        extra.insert("report_views".into(), json!(payload.report_views));
        snapshot["report_views"] = json!(payload.report_views);
    }
    json!({
        "meeting_id": payload.state_snapshot.meeting_id,
        "request_id": payload.request_id,
        "state_snapshot": snapshot,
        "new_segments": payload.new_segments,
        "known_segment_ids": payload.new_segments.iter().chain(&payload.recent_segments).map(|s| &s.id).collect::<Vec<_>>(),
        "is_consolidation": payload.is_consolidation,
        "is_polish": payload.is_polish,
        "is_notes": payload.is_note_taker,
        "system_prompt": copilot_system_prompt(payload.is_note_taker),
        "extra": extra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds a decision about the first line, then asks a question and resolves it.
    struct ScriptedNotes;

    #[async_trait]
    impl MeetingAgentCore for ScriptedNotes {
        async fn initialize(&self) -> MeetingResult<()> {
            Ok(())
        }
        async fn probe_tools(&self) -> MeetingResult<bool> {
            Ok(true)
        }
        async fn run_pass(
            &self,
            payload: CheckpointPayload,
            host: Arc<dyn MeetingToolHost>,
            on_activity: Option<OnActivity>,
        ) -> AgentPassResult {
            if let Some(show) = on_activity {
                show(ActivityTick::thinking());
            }
            let line = &payload.new_segments[0].id;
            let added = host.execute_tool(
                "patch_state",
                &json!({ "ops": [
                    { "op": "add_item", "card": "decisions", "text": "Ship on Friday",
                      "evidence": [line] },
                    { "op": "add_item", "card": "nowhere", "text": "Not a card",
                      "evidence": [line] },
                ]}),
            );
            let id = target_id(&added.payload["results"][0]);
            let revision = &added.payload["results"][0]["effect"]["item"]["revision"];
            host.execute_tool(
                "patch_state",
                &json!({ "ops": [{ "op": "update_item", "id": id, "base_revision": revision,
                    "set": { "text": "Ship on Monday" }, "evidence": [line] }]}),
            );
            let past = host.execute_tool("search_past_meetings", &json!({ "query": "x" }));
            assert_eq!(past.payload["disabled"], true);
            AgentPassResult {
                ok: true,
                text: String::new(),
                error: None,
                canceled: false,
                tool_calls: 2,
                turns: 1,
                usage: LlmUsage::default(),
            }
        }
        fn cancel(&self) {}
        fn shutdown(&self) {}
        fn is_online(&self) -> bool {
            true
        }
        fn total_usage(&self) -> LlmUsage {
            LlmUsage::default()
        }
    }

    /// The other computer, without a network between them.
    struct NextDoor;

    #[async_trait]
    impl RemoteNotes for NextDoor {
        async fn check(&self) -> Result<(), String> {
            Ok(())
        }
        async fn run(
            &self,
            request: Value,
            on_activity: Option<OnActivity>,
        ) -> Result<Value, String> {
            Ok(run_pass_for_client(Arc::new(ScriptedNotes), &request, on_activity).await)
        }
    }

    fn line(id: &str, text: &str) -> StoredSegment {
        StoredSegment {
            text: text.to_owned(),
            ..blank_segment(id)
        }
    }

    #[tokio::test]
    async fn notes_taken_on_the_host_land_in_this_meeting() {
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("m_1", "Plan"),
            None,
        ));
        let lines = store
            .append_segments(vec![line("sg_1", "Let's ship on Monday.")])
            .unwrap();
        let host = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "agent",
            Arc::new(DisabledReadSources),
        ));
        let core = RemoteNotesCore::new(Arc::new(NextDoor));
        core.initialize().await.unwrap();
        let ticks = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&ticks);
        let done = core
            .run_pass(
                CheckpointPayload {
                    request_id: "r1".to_owned(),
                    state_snapshot: store.snapshot(),
                    recent_segments: Vec::new(),
                    new_segments: lines,
                    is_polish: false,
                    is_consolidation: false,
                    is_note_taker: false,
                    note_adjustment: None,
                    report_views: Vec::new(),
                },
                host,
                Some(Arc::new(move |_| *seen.lock().unwrap() += 1)),
            )
            .await;
        assert!(done.ok, "{done:?}");
        assert_eq!(done.tool_calls, 2);
        assert_eq!(*ticks.lock().unwrap(), 1);
        let decisions = &store.snapshot().cards["decisions"];
        assert_eq!(decisions.len(), 1);
        // The change to an item the host had just made found the one made here.
        assert_eq!(decisions[0].text, "Ship on Monday");
        assert_eq!(decisions[0].evidence, ["sg_1"]);
        assert_eq!(decisions[0].author_type, crate::state::AuthorType::Agent);
    }

    #[test]
    fn a_meeting_from_python_openwhisper_is_read() {
        let request = json!({
            "meeting_id": "m_9",
            "known_segment_ids": ["sg_old"],
            "state_snapshot": {
                "meeting_id": "m_9",
                "title": "Budget",
                "topic": { "current": "Q3 budget", "history": [] },
                "finalization": { "status": "pending", "message": "" },
                "cards": { "decisions": [
                    { "id": "it_1", "card": "decisions", "text": "Cut travel", "data": {},
                      "status": "proposed", "author_type": "agent", "author_id": null,
                      "pinned": false, "revision": 2, "evidence": ["sg_2"],
                      "created_at": "2026-01-01T00:00:00", "updated_at": "2026-01-01T00:00:00",
                      "review": {}, "citation_check": {} },
                    { "text": "no id" }
                ]},
                "questions": [{ "id": "q_1", "text": "Who signs?", "status": "open",
                    "evidence": [], "asked_at": "2026-01-01T00:00:00", "thread": [] }],
                "recent_transcript_context": [{ "id": "sg_3", "text": "Earlier." }],
            },
        });
        let state = state_from_wire(&request);
        assert_eq!(state.title, "Budget");
        assert_eq!(state.topic, "Q3 budget");
        assert_eq!(state.cards["decisions"].len(), 1);
        assert_eq!(state.questions[0].created_at, "2026-01-01T00:00:00");
        let new = segments_from_wire(&json!([{ "id": "sg_4", "start_s": 3, "text": "Agreed." }]));
        let ids: Vec<String> = copy_of_meeting(&request, &state, &new)
            .segments()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, ["sg_4", "sg_old", "sg_2", "sg_3"]);
    }

    #[tokio::test]
    async fn canceling_stops_a_pass_on_the_host() {
        struct Slow;
        #[async_trait]
        impl RemoteNotes for Slow {
            async fn check(&self) -> Result<(), String> {
                Ok(())
            }
            async fn run(&self, _: Value, _: Option<OnActivity>) -> Result<Value, String> {
                std::future::pending().await
            }
        }
        let store = Arc::new(MeetingStateStore::new(MeetingState::new("m", "M"), None));
        let host = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "agent",
            Arc::new(DisabledReadSources),
        ));
        let core = Arc::new(RemoteNotesCore::new(Arc::new(Slow)));
        let running = Arc::clone(&core);
        let writer = Arc::clone(&host);
        let pass = tokio::spawn(async move {
            running
                .run_pass(
                    CheckpointPayload {
                        request_id: "r".to_owned(),
                        state_snapshot: store.snapshot(),
                        recent_segments: Vec::new(),
                        new_segments: Vec::new(),
                        is_polish: false,
                        is_consolidation: false,
                        is_note_taker: false,
                        note_adjustment: None,
                        report_views: Vec::new(),
                    },
                    writer,
                    None,
                )
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        core.cancel();
        assert!(pass.await.unwrap().canceled);
        assert!(!host.writes_allowed());
    }
}
