use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use ow_ai::agents::{FakeAgentRunner, PassOutcome};
use ow_ai::error::{AiError, CancelToken};
use ow_ai::judge::{FastJudge, REVIEW_NEEDS_LOCAL_JUDGE, VOICE_NEEDS_LOCAL_JUDGE};
use ow_ai::llm::client::{MockLlmClient, TextLlmClient};
use ow_ai::llm::profiles::builtin_profile;
use ow_ai::llm::protocol::{LlmUsage, StreamEvent, TextResult, ToolCall, ToolFunction};
use ow_core::InsightReviewSensitivity;
use ow_db::{Database, MeetingsRepository, NewMeeting, NewMeetingSegment};
use ow_meeting::agent::{
    AgentCoreSelection, CheckpointPayload, InstalledAgentCore, MeetingAgentCore, MeetingToolHost,
    NativeAgentConfig, NativeAgentCore, PassBudgets, REVOKED_AGENT_SOURCES_MESSAGE, StoreToolHost,
    resolve_agent_core_selection,
};
use ow_meeting::intel::{
    CitationVerifier, CombinedReadSources, DEFAULT_WAKE_NAMES, InsightReviewer,
    KnowledgeFolderIndex, LiveHighlightsStatus, LiveHighlightsWorker, MeetingRecallService,
    SEMANTIC_SEARCH_LOCAL_MESSAGE, VoiceCommandListener, compile_wake_pattern, mentions_assistant,
    voice_command_guide,
};
use ow_meeting::state::{MeetingState, MeetingStateStore, StoredSegment};
use serde_json::{Value, json};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;

struct ScriptedJudge {
    local: bool,
    response: Value,
}

#[async_trait]
impl FastJudge for ScriptedJudge {
    async fn judge(
        &self,
        _state: &Value,
        _questions: &Value,
        _timeout_s: Option<f64>,
        _cancel: &CancelToken,
    ) -> Option<Value> {
        Some(self.response.clone())
    }

    fn model(&self) -> String {
        if self.local {
            "local-jev".to_owned()
        } else {
            "cloud-jev".to_owned()
        }
    }

    fn is_local(&self) -> bool {
        self.local
    }
}

fn write_zip_entries(path: &Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for &(name, body) in entries {
        zip.start_file(name, opts).expect("start file");
        zip.write_all(body.as_bytes()).expect("write");
    }
    zip.finish().expect("finish");
}

#[tokio::test]
async fn native_agent_loop_executes_tools_sums_usage_and_maps_legacy_cores() {
    assert_eq!(
        resolve_agent_core_selection("pi"),
        AgentCoreSelection::Native
    );
    assert_eq!(
        resolve_agent_core_selection("opencode"),
        AgentCoreSelection::Native
    );
    assert_eq!(
        resolve_agent_core_selection("direct"),
        AgentCoreSelection::Native
    );
    assert_eq!(
        resolve_agent_core_selection("claude_code"),
        AgentCoreSelection::Installed("claude_code".to_owned())
    );

    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_agent", "Architecture Review"),
        None,
    ));
    store
        .append_segments(vec![StoredSegment {
            id: "sg_100".to_owned(),
            seq: 1,
            start_s: 5.0,
            end_s: 12.0,
            text: "We decided to adopt Rust for the native meeting agent.".to_owned(),
            channel: "mic".to_owned(),
            speaker_participant_id: None,
            speaker_label: Some("Me".to_owned()),
            speaker_pinned: false,
            speaker_source: "channel".to_owned(),
        }])
        .expect("append");

    let mock_llm = Arc::new(MockLlmClient::new());
    // Turn 1: noop probe
    mock_llm.push_stream(
        vec![StreamEvent::tool_call_start("call_noop", "noop")],
        Ok(TextResult {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_noop".to_owned(),
                function: ToolFunction {
                    name: "noop".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
            assistant_message: json!({ "role": "assistant", "content": "" }),
            usage: Some(LlmUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                requests: 1,
            }),
            finish_reason: "tool_calls".to_owned(),
        }),
    );
    // Turn 2: checkpoint calls patch_state (including a forbidden past:... evidence ref that gets stripped!)
    mock_llm.push_stream(
        vec![
            StreamEvent::thinking_start(),
            StreamEvent::tool_call_start("call_patch", "patch_state"),
        ],
        Ok(TextResult {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_patch".to_owned(),
                function: ToolFunction {
                    name: "patch_state".to_owned(),
                    arguments: json!({
                        "ops": [{
                            "op": "add_item",
                            "card": "decisions",
                            "text": "Adopt Rust native meeting agent",
                            "evidence": ["sg_100", "past:old:sg_9"]
                        }]
                    })
                    .to_string(),
                },
            }],
            assistant_message: json!({
                "role": "assistant",
                "tool_calls": [{
                    "id": "call_patch",
                    "type": "function",
                    "function": { "name": "patch_state", "arguments": "{}" }
                }]
            }),
            usage: Some(LlmUsage {
                prompt_tokens: 100,
                completion_tokens: 40,
                total_tokens: 140,
                requests: 1,
            }),
            finish_reason: "tool_calls".to_owned(),
        }),
    );
    // Turn 3: final assistant summary sentence
    mock_llm.push_stream(
        vec![StreamEvent::text_delta("Recorded the decision.")],
        Ok(TextResult {
            text: "Recorded the decision.".to_owned(),
            tool_calls: Vec::new(),
            assistant_message: json!({ "role": "assistant", "content": "Recorded the decision." }),
            usage: Some(LlmUsage {
                prompt_tokens: 120,
                completion_tokens: 20,
                total_tokens: 140,
                requests: 1,
            }),
            finish_reason: "stop".to_owned(),
        }),
    );

    let profile = builtin_profile("openai").expect("openai profile");
    let core = NativeAgentCore::new(
        Arc::clone(&mock_llm) as Arc<dyn TextLlmClient>,
        NativeAgentConfig {
            profile,
            api_key: "sk-test".to_owned(),
            model: "gpt-4o-mini".to_owned(),
            reasoning_level: None,
            budgets: PassBudgets::default(),
        },
    );
    core.initialize().await.expect("init");
    assert!(core.probe_tools().await.expect("probe"));

    let sources = Arc::new(CombinedReadSources::new("m_agent", None, None));
    let host: Arc<dyn MeetingToolHost> =
        Arc::new(StoreToolHost::new(Arc::clone(&store), "copilot", sources));

    let payload = CheckpointPayload {
        request_id: "req_1".to_owned(),
        state_snapshot: store.snapshot(),
        recent_segments: Vec::new(),
        new_segments: store.segments(),
        is_polish: false,
        is_consolidation: false,
        is_note_taker: false,
        note_adjustment: None,
        report_views: Vec::new(),
    };
    let res = core.run_pass(payload, host, None).await;
    assert!(res.ok);
    assert_eq!(res.tool_calls, 1);
    assert_eq!(res.turns, 2);
    // Summed token usage across both turns (`a27-pass-usage-summed`)
    assert_eq!(res.usage.prompt_tokens, 220);
    assert_eq!(res.usage.completion_tokens, 60);
    assert_eq!(res.usage.total_tokens, 280);
    assert_eq!(res.usage.requests, 2);

    // Decision landed with only valid current-meeting `sg_100` evidence (`past:...` stripped)
    let snap = store.snapshot();
    assert_eq!(snap.cards["decisions"].len(), 1);
    assert_eq!(snap.cards["decisions"][0].evidence, vec!["sg_100"]);
}

#[tokio::test]
async fn revoked_agent_cannot_read_past_meetings_or_knowledge_folder_and_installed_agent_runs() {
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let past = repo
        .create(NewMeeting {
            id: Some("m_old".to_owned()),
            title: "Vendor Renewal".to_owned(),
            ..Default::default()
        })
        .expect("create past");
    repo.add_segment(NewMeetingSegment {
        id: Some("sg_old1".to_owned()),
        meeting_id: past.id.clone(),
        seq: 1,
        channel: Some("mic".to_owned()),
        start_ms: 0,
        end_ms: 2000,
        text: "Acme renewal contract signed for 12 months.".to_owned(),
        ..Default::default()
    })
    .expect("seg");

    let tmp = tempdir().expect("tmp");
    std::fs::write(
        tmp.path().join("notes.md"),
        "Project Zephyr architecture guide.",
    )
    .unwrap();
    std::fs::write(tmp.path().join("plain.txt"), "Zephyr rollout checklist.").unwrap();
    write_zip_entries(
        &tmp.path().join("spec.docx"),
        &[(
            "word/document.xml",
            "<w:document><w:body><w:p><w:t>Zephyr DOCX specification</w:t></w:p></w:body></w:document>",
        )],
    );
    write_zip_entries(
        &tmp.path().join("deck.pptx"),
        &[(
            "ppt/slides/slide1.xml",
            "<p:sld><a:t>Zephyr slide deck milestone</a:t></p:sld>",
        )],
    );
    write_zip_entries(
        &tmp.path().join("budget.xlsx"),
        &[(
            "xl/sharedStrings.xml",
            "<sst><si><t>Zephyr Q4 Budget</t></si></sst>",
        )],
    );

    let kb = KnowledgeFolderIndex::new(tmp.path());
    let kb_hits = kb.search("Zephyr", 10).expect("search kb");
    assert_eq!(kb_hits.len(), 5);
    assert!(kb.safe_resolve("../escape.txt").is_err());

    let recall = Arc::new(MeetingRecallService::new(Arc::clone(&repo)));
    let sources = Arc::new(CombinedReadSources::new("m_now", Some(recall), Some(kb)));
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_now", "Now"),
        None,
    ));
    let host = StoreToolHost::new(Arc::clone(&store), "agent", sources);

    // While active, both read tools work
    let past_res = host.execute_tool("search_past_meetings", &json!({ "query": "renewal" }));
    assert!(past_res.ok);
    assert!(!past_res.payload["hits"].as_array().unwrap().is_empty());

    let file_res = host.execute_tool("search_context_files", &json!({ "query": "Zephyr" }));
    assert!(file_res.ok);
    assert_eq!(file_res.payload["hits"].as_array().unwrap().len(), 5);

    // Once revoked (`a29-revoked-agent-reads`), BOTH read tools refuse with exact copy!
    host.revoke();
    let past_revoked = host.execute_tool("search_past_meetings", &json!({ "query": "renewal" }));
    assert!(!past_revoked.ok);
    assert_eq!(past_revoked.payload["disabled"], true);
    assert_eq!(past_revoked.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);

    let file_revoked = host.execute_tool("search_context_files", &json!({ "query": "Zephyr" }));
    assert!(!file_revoked.ok);
    assert_eq!(file_revoked.payload["disabled"], true);
    assert_eq!(file_revoked.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);

    // InstalledAgentCore delegates cleanly to InstalledAgentRunner
    let fake_runner = Arc::new(FakeAgentRunner::new());
    fake_runner.register_agent(ow_ai::agents::InstalledAgent {
        id: "claude_code".to_owned(),
        path: std::path::PathBuf::from("claude"),
        version: "2.1.5".to_owned(),
        account: "pro".to_owned(),
        signed_in: Some(true),
        problem: String::new(),
    });
    fake_runner.push_outcome(PassOutcome {
        ok: true,
        text: "Installed pass done.".to_owned(),
        error: String::new(),
        usage: json!({ "prompt_tokens": 50, "completion_tokens": 10, "total_tokens": 60 }),
        canceled: false,
    });
    let installed_core = InstalledAgentCore::new("claude_code", "sonnet", "medium", fake_runner);
    installed_core.initialize().await.expect("installed init");
    let host2: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
        Arc::clone(&store),
        "claude_code",
        Arc::new(CombinedReadSources::new("m_now", None, None)),
    ));
    let out = installed_core
        .run_pass(
            CheckpointPayload {
                request_id: "r_inst".to_owned(),
                state_snapshot: store.snapshot(),
                recent_segments: Vec::new(),
                new_segments: vec![],
                is_polish: false,
                is_consolidation: false,
                is_note_taker: false,
                note_adjustment: None,
                report_views: vec![],
            },
            host2,
            None,
        )
        .await;
    assert!(out.ok);
    assert_eq!(out.usage.total_tokens, 60);
}

#[test]
fn shared_recall_cannot_read_the_current_meeting_by_id_or_search() {
    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    for (id, words) in [
        ("m_previous", "Earlier budget"),
        ("m_active", "Private budget"),
    ] {
        repo.create(NewMeeting {
            id: Some(id.into()),
            title: words.into(),
            ..Default::default()
        })
        .unwrap();
        repo.add_segment(NewMeetingSegment {
            id: Some(format!("sg_{id}")),
            meeting_id: id.into(),
            seq: 1,
            channel: Some("mic".into()),
            start_ms: 0,
            end_ms: 1000,
            text: words.into(),
            ..Default::default()
        })
        .unwrap();
    }
    let store = MeetingStateStore::open_from_db(repo.clone(), "m_active").unwrap();
    let recall = Arc::new(MeetingRecallService::new(repo));
    // This reader, like the desktop's, was created before the meeting had an ID.
    let sources = Arc::new(CombinedReadSources::new("", Some(recall), None));
    let host = StoreToolHost::new(Arc::new(store), "agent", sources);
    let direct = host.execute_tool("search_past_meetings", &json!({"meeting_id":"m_active"}));
    assert_eq!(direct.payload["hits"], json!([]));
    let search = host.execute_tool("search_past_meetings", &json!({"query":"budget"}));
    let hits = search.payload["hits"].as_array().unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|hit| hit["meeting_id"] == "m_previous"));
}

#[tokio::test]
async fn local_only_fast_judgments_for_voice_highlights_citations_review_and_semantic_search() {
    // OpenWhisper default wake names match case-insensitively and hyphen-insensitively
    let names: Vec<String> = DEFAULT_WAKE_NAMES.iter().map(|s| (*s).to_owned()).collect();
    let pat = compile_wake_pattern(&names);
    assert!(mentions_assistant(
        "RustyWhisper, mark that as a decision",
        pat.as_ref()
    ));
    assert!(mentions_assistant(
        "Hey open-whisper, new topic: Q4",
        pat.as_ref()
    ));
    assert!(mentions_assistant(
        "Note taker please replace Acme with Acme Labs",
        pat.as_ref()
    ));
    assert!(!mentions_assistant(
        "Let us talk about deployment.",
        pat.as_ref()
    ));

    let guide = voice_command_guide(&[]);
    assert!(
        guide["wake_names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "OpenWhisper")
    );

    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_fast", "Fast"),
        None,
    ));
    let seg1 = StoredSegment {
        id: "sg_1".to_owned(),
        seq: 1,
        start_s: 1.0,
        end_s: 3.0,
        text: "We will launch on Monday.".to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    };
    let seg2 = StoredSegment {
        id: "sg_2".to_owned(),
        seq: 2,
        start_s: 4.0,
        end_s: 6.0,
        text: "RustyWhisper, mark that as a decision.".to_owned(),
        channel: "mic".to_owned(),
        speaker_participant_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    };
    store
        .append_segments(vec![seg1, seg2.clone()])
        .expect("append");

    // 1. Cloud judge MUST be refused everywhere (`a29-local-meeting-judgments`)
    let cloud_judge: Arc<dyn FastJudge> = Arc::new(ScriptedJudge {
        local: false,
        response: json!({ "q": 0.99 }),
    });

    let vl_cloud =
        VoiceCommandListener::new(Arc::clone(&store), Some(Arc::clone(&cloud_judge)), None);
    let vc_res = vl_cloud.observe(&seg2).await;
    assert_eq!(vc_res.feedback.as_ref().unwrap().phase, "unavailable");
    assert_eq!(
        vc_res.feedback.as_ref().unwrap().message,
        VOICE_NEEDS_LOCAL_JUDGE
    );

    let hl_cloud =
        LiveHighlightsWorker::new(Arc::clone(&store), true, Some(Arc::clone(&cloud_judge)));
    assert_eq!(
        hl_cloud.refresh_status(),
        LiveHighlightsStatus::NeedsInsights
    );
    assert!(hl_cloud.finalize().await.is_empty());
    assert_eq!(store.snapshot().live_highlights_status, "needs_insights");

    let cit_cloud = CitationVerifier::new(Some(Arc::clone(&cloud_judge)));
    assert!(cit_cloud.verify_store(&store).await.is_err());

    let rev_cloud = InsightReviewer::new(
        Some(Arc::clone(&cloud_judge)),
        InsightReviewSensitivity::Normal,
        4.0,
    );
    assert_eq!(rev_cloud.per_question_timeout_s(), 12.0);
    let rev_out = rev_cloud.run(&store).await;
    assert_eq!(rev_out.status, "unavailable");
    assert_eq!(rev_out.message, REVIEW_NEEDS_LOCAL_JUDGE);

    // 2. Local judge works even with cloud_enabled == false!
    let local_choice_judge: Arc<dyn FastJudge> = Arc::new(ScriptedJudge {
        local: true,
        response: json!({
            "q": { "choice": "mark_decision", "confidence": 0.92 }
        }),
    });
    let vl_local = VoiceCommandListener::new(Arc::clone(&store), Some(local_choice_judge), None);
    let vc_ok = vl_local.observe(&seg2).await;
    assert_eq!(vc_ok.applied_ops, 1);
    assert_eq!(store.snapshot().cards["decisions"].len(), 1);
    assert_eq!(
        store.snapshot().cards["decisions"][0].text,
        "We will launch on Monday."
    );

    let local_hl_judge: Arc<dyn FastJudge> = Arc::new(ScriptedJudge {
        local: true,
        response: json!({
            "decision": 0.88, "decision_anchor": { "choice": "sg_1" }, "q": 0.91, "p0": 0.91, "p1": 0.6
        }),
    });
    let hl_local =
        LiveHighlightsWorker::new(Arc::clone(&store), true, Some(Arc::clone(&local_hl_judge)));
    assert_eq!(hl_local.refresh_status(), LiveHighlightsStatus::Running);
    let final_hls = hl_local.finalize().await;
    assert!(!final_hls.is_empty());

    let cit_local = CitationVerifier::new(Some(Arc::clone(&local_hl_judge)));
    assert!(cit_local.verify_store(&store).await.expect("verify") >= 1);

    // Semantic search falls back to keyword with message when judge is cloud (`a30-dashboard-local-judgments`)
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let m = repo
        .create(NewMeeting {
            id: Some("m_sem".to_owned()),
            title: "Launch Sync".to_owned(),
            ..Default::default()
        })
        .expect("m");
    repo.add_segment(NewMeetingSegment {
        meeting_id: m.id,
        seq: 1,
        start_ms: 0,
        end_ms: 1000,
        text: "Launch checklist finalized.".to_owned(),
        ..Default::default()
    })
    .expect("seg");
    let recall = MeetingRecallService::new(repo);
    let sem_fallback = recall
        .semantic_search("Launch", Some(cloud_judge), 10)
        .await
        .expect("fallback");
    assert!(!sem_fallback.used_semantic);
    assert_eq!(
        sem_fallback.message.as_deref(),
        Some(SEMANTIC_SEARCH_LOCAL_MESSAGE)
    );
    assert!(!sem_fallback.hits.is_empty());

    let sem_local = recall
        .semantic_search("Launch", Some(local_hl_judge), 10)
        .await
        .expect("local semantic");
    assert!(sem_local.used_semantic);
    assert!(sem_local.message.unwrap().contains("on this computer"));
}

#[tokio::test]
async fn provider_error_is_sanitized_in_native_agent_loop() {
    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_stream(
        vec![],
        Err(ow_ai::llm::errors::status_stream_error(
            "OpenRouter",
            401,
            &[],
            r#"{"error":{"message":"Invalid key Bearer sk-secret12345678901234567890 at https://api.example.com?token=abc"}}"#,
            false,
        )),
    );
    let profile = builtin_profile("openrouter").expect("or");
    let core = NativeAgentCore::new(
        Arc::clone(&mock_llm) as Arc<dyn TextLlmClient>,
        NativeAgentConfig {
            profile,
            api_key: "sk-key".to_owned(),
            model: "openrouter/free".to_owned(),
            reasoning_level: None,
            budgets: PassBudgets::default(),
        },
    );
    core.initialize().await.expect("init");
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_err", "Err"),
        None,
    ));
    let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
        Arc::clone(&store),
        "copilot",
        Arc::new(CombinedReadSources::new("m_err", None, None)),
    ));
    let res = core
        .run_pass(
            CheckpointPayload {
                request_id: "r_err".to_owned(),
                state_snapshot: store.snapshot(),
                recent_segments: Vec::new(),
                new_segments: vec![],
                is_polish: false,
                is_consolidation: false,
                is_note_taker: false,
                note_adjustment: None,
                report_views: vec![],
            },
            host,
            None,
        )
        .await;
    assert!(!res.ok);
    let err = res.error.unwrap();
    assert!(err.starts_with("OpenRouter model turn failed (HTTP 401)"));
    assert!(!err.contains("sk-secret"));
    assert!(!err.contains("token=abc"));
    let _ = AiError::Canceled;
}
