//! Golden-vector parity tests for `ow-meeting`.
//!
//! Mirrors the upstream meeting case modules in `tools/parity/cases/`:
//! - `meeting.state.{patches,review,schema,repair,custom_reports}.py`, `meeting.fast_state.py`,
//!   `meeting.content.py`, `meeting.stored.py`, `meeting.dev_fixture.py`
//! - `meeting.corrections.py`
//! - `meeting.agent.{base,installed.drivers,scheduler,tool_policy,prompts,typesafe_signals}.py` & `meeting.reinsight.py`
//! - `meeting.custom_report.py` & `meeting.voice_help.py`
//! - `meeting.capture.{health,spool}.py`, `meeting.platform.py`, & `meeting.time_utils.py`
//! - `meeting.export.{markdown,json_export,bulk,transcript_txt}.py`
//! - `meeting.end_run.py`, `meeting.recovery.py`, & `meeting.refinalize.py`
//! - `meeting.context_folder.py`, `meeting.recall.py`, `meeting.semantic_search.py`
//! - `meeting.diarize.{clustering,fbank,embedder,assign}.py`
//! - `meeting.asr.{engine,offline}.py`
//! - `meeting.web.{api,auth,ws}.py`
//! - Loopback SSE agent performance budgets (`agent_ttft_overhead_p95_ms`, `agent_pass_overhead_p95_ms`)
//!
//! All intentional privacy/architecture differences documented in `docs/port/differences.md`
//! (`a24-*`..`a31-*`) are explicitly preserved and verified.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ow_ai::agents::{FakeAgentRunner, PassOutcome};
use ow_ai::error::CancelToken;
use ow_ai::judge::FastJudge;
use ow_ai::llm::client::{MockLlmClient, TextLlmClient};
use ow_ai::llm::profiles::builtin_profile;
use ow_ai::llm::protocol::{LlmUsage, TextResult};
use ow_core::{AppSettings, MeetingSpeakerIdBackend};
use ow_db::{Database, MeetingsRepository, NewMeeting, NewMeetingSegment};
use ow_engine::TARGET_SAMPLE_RATE;
use ow_meeting::agent::tools::DisabledReadSources;
use ow_meeting::agent::{
    AgentCoreSelection, CheckpointPayload, CheckpointScheduler, InstalledAgentCore,
    MEETING_TOOL_NAMES, MeetingAgentCore, MeetingToolHost, REVOKED_AGENT_SOURCES_MESSAGE,
    ReadSourceProvider, ReportView, SchedulerConfig, StoreToolHost, build_checkpoint_prompt,
    build_consolidation_prompt, build_polish_prompt, copilot_system_prompt, format_segment_line,
    mcp_meeting_tool_definitions, meeting_function_tools, noop_function_tool, render_compact_state,
    resolve_agent_core_selection, sanitize_evidence_ids,
};
use ow_meeting::asr::{
    drop_overlapped_prefix, is_digital_silence_pcm16, is_hallucination, offline_segment_id,
    remove_mic_echo, stable_segment_id,
};
use ow_meeting::capture::{
    AudioChannel, AudioFrame, MeetingClock, MeetingSpool, mix_loopback_to_mono, read_wav_pcm16,
    resample_to_16k, should_try_stereo_loopback_fallback,
};
use ow_meeting::consent::{
    ConsentDestination, DenyAllConsentGate, resolve_meeting_speaker_backend,
};
use ow_meeting::diarize::{
    FakeSpeakerEmbedder, MAX_CLUSTERS, OnlineDiarizer, OnnxWeSpeakerEmbedder, SpeakerEmbedder,
    average_linkage, compute_fbank_80, cosine_similarity, l2_normalize,
};
use ow_meeting::export::{
    ExportFormat, demote_headings, export_bulk_zip, export_meeting, format_elapsed, format_mmss,
    sanitize_filename,
};
use ow_meeting::finalization::{
    EndRun, FinalizationPlanOptions, FinalizationStepKey, POLISH_MAX_SEGMENTS,
    POLISH_MAX_TEXT_CHARS, polish_blocks, summary_stats,
};
use ow_meeting::intel::knowledge::{extract_plain_bytes, sanitize_foreign_segment_ids};
use ow_meeting::intel::reports::clean_report_and_title;
use ow_meeting::intel::{
    CombinedReadSources, CustomReportRunner, KnowledgeFolderIndex, MeetingRecallService,
    SEMANTIC_SEARCH_LOCAL_MESSAGE, render_report_corpus,
};
use ow_meeting::refinalize::{FINALIZATION_BUSY_MSG, RefinalizeCoordinator};
use ow_meeting::state::{
    ActorType, CardItem, CustomReportRecord, HighlightPulse, MAX_DATA_JSON_LEN, MAX_ITEM_TEXT_LEN,
    MeetingState, MeetingStateStore, OccurrenceRule, StoredSegment, TermCorrectionRule,
    apply_single_op, apply_term_corrections, check_data_size, check_text, correct_segment_text,
    correct_text_simultaneous, filter_notes_ops, item_text_too_similar, live_note_ids,
    normalize_item_text, repair_meeting_state, segment_fingerprint, valid_segment_fingerprint,
    vocabulary_hint, vocabulary_terms,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;

fn seg(id: &str, channel: &str, start_s: f64, end_s: f64, text: &str) -> StoredSegment {
    StoredSegment {
        id: id.to_owned(),
        seq: 1,
        start_s,
        end_s,
        text: text.to_owned(),
        channel: channel.to_owned(),
        speaker_participant_id: None,
        speaker_label: Some(if channel == "mic" { "Me" } else { "Others" }.to_owned()),
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    }
}

fn saw_signal_i16(frames: usize, amp: i64, step: i64) -> Vec<i16> {
    (0..frames as i64)
        .map(|i| (((i * step) % 65_536) * 2 * amp / 65_536 - amp) as i16)
        .collect()
}

fn lcg_int16(count: usize, seed: u64) -> Vec<i16> {
    let mut state = seed;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        out.push(((state >> 48) as i32 - 32_768) as i16);
    }
    out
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

type RecordedSourceCall = (String, String, Option<String>, usize);

struct RecordingSources {
    calls: std::sync::Mutex<Vec<RecordedSourceCall>>,
}

impl RecordingSources {
    fn new() -> Self {
        Self {
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl ReadSourceProvider for RecordingSources {
    fn search_past_meetings(&self, query: &str, meeting_id: Option<&str>, limit: usize) -> Value {
        self.calls.lock().unwrap().push((
            "search_past_meetings".to_owned(),
            query.to_owned(),
            meeting_id.map(str::to_owned),
            limit,
        ));
        json!({ "ok": true, "hits": [], "text": "ok" })
    }

    fn search_context_files(
        &self,
        query: &str,
        relative_path: Option<&str>,
        limit: usize,
    ) -> Value {
        self.calls.lock().unwrap().push((
            "search_context_files".to_owned(),
            query.to_owned(),
            relative_path.map(str::to_owned),
            limit,
        ));
        json!({ "ok": true, "hits": [], "text": "ok" })
    }
}

struct FixedJudge {
    local: bool,
    score: f64,
}

#[async_trait]
impl FastJudge for FixedJudge {
    async fn judge(
        &self,
        _state: &Value,
        questions: &Value,
        _timeout_s: Option<f64>,
        _cancel: &CancelToken,
    ) -> Option<Value> {
        if questions["q"]["type"] == "choice" {
            return Some(json!({"q":{"choice":"supported","confidence":self.score}}));
        }
        Some(Value::Object(
            questions
                .as_object()?
                .keys()
                .map(|key| (key.clone(), json!(self.score)))
                .collect(),
        ))
    }

    fn model(&self) -> String {
        if self.local { "local-jev" } else { "cloud-jev" }.to_owned()
    }

    fn is_local(&self) -> bool {
        self.local
    }
}

struct StubCore {
    online: bool,
    fail_with: std::sync::Mutex<Vec<Option<String>>>,
}

impl StubCore {
    fn new(results: Vec<Option<String>>) -> Self {
        Self {
            online: true,
            fail_with: std::sync::Mutex::new(results),
        }
    }
}

#[async_trait]
impl MeetingAgentCore for StubCore {
    async fn initialize(&self) -> ow_meeting::MeetingResult<()> {
        Ok(())
    }

    async fn probe_tools(&self) -> ow_meeting::MeetingResult<bool> {
        Ok(self.online)
    }

    async fn run_pass(
        &self,
        _payload: CheckpointPayload,
        _tool_host: Arc<dyn MeetingToolHost>,
        _on_activity: Option<Arc<dyn Fn(ow_meeting::agent::ActivityTick) + Send + Sync>>,
    ) -> ow_meeting::agent::AgentPassResult {
        let next = {
            let mut q = self.fail_with.lock().unwrap();
            if q.is_empty() { None } else { q.remove(0) }
        };
        match next {
            None => ow_meeting::agent::AgentPassResult {
                ok: true,
                text: "ok".to_owned(),
                error: None,
                canceled: false,
                tool_calls: 0,
                turns: 1,
                usage: LlmUsage::default(),
            },
            Some(err) => {
                ow_meeting::agent::AgentPassResult::failure(err, false, LlmUsage::default())
            }
        }
    }

    fn cancel(&self) {}
    fn shutdown(&self) {}
    fn is_online(&self) -> bool {
        self.online
    }
    fn total_usage(&self) -> LlmUsage {
        LlmUsage::default()
    }
}

// ============================================================================
// 1. State patches, schema, repair, custom_reports, fast_state
//    (`meeting.state.{patches,review,schema,repair,custom_reports}.py`, `meeting.fast_state.py`)
// ============================================================================

#[test]
fn state_patches_text_data_evidence_similarity_and_card_protection_parity() {
    // normalize_item_text golden cases (`meeting.state.patches.py:559-561`)
    assert_eq!(normalize_item_text("Budget APPROVED!!"), "budget approved");
    assert_eq!(normalize_item_text("  café crème  "), "café crème");
    assert_eq!(normalize_item_text("x__y--z"), "x y z");
    assert_eq!(normalize_item_text("!!!"), "");
    assert_eq!(normalize_item_text("tab\tand\nnewline"), "tab and newline");

    // item_text_too_similar golden cases (`meeting.state.patches.py:562-570`)
    assert!(item_text_too_similar(
        "Budget approved",
        "budget approved!",
        0.6,
        0.75
    ));
    // Python 59407954 requires at least four distinct tokens on both sides
    // before containment alone can reject a more specific claim.
    assert!(!item_text_too_similar(
        "Budget approved",
        "Budget approved for hiring",
        0.6,
        0.75
    ));
    assert!(item_text_too_similar(
        "one two three four five",
        "one two three four six seven",
        0.6,
        0.75
    ));
    assert!(item_text_too_similar(
        "one two three four",
        "one two three four five six seven eight",
        0.6,
        0.75
    ));
    assert!(item_text_too_similar(
        "one two three four",
        "one two three four five six seven eight",
        0.6,
        0.9
    ));
    assert!(!item_text_too_similar(
        "one two three nine",
        "one two three four five six seven eight",
        0.6,
        0.9
    ));
    assert!(item_text_too_similar("a b c", "a b d", 0.5, 0.75));
    assert!(!item_text_too_similar("a b c", "a b d", 0.75, 0.9));
    assert!(!item_text_too_similar("", "x", 0.6, 0.75));
    assert!(!item_text_too_similar("!!!", "!!!", 0.6, 0.75));
    assert!(!item_text_too_similar("café", "caf", 0.6, 0.75));

    // check_data_size golden cases (`meeting.state.patches.py:145-147, 571-572`)
    let sized = |length: usize, accents: usize| {
        let s = format!(
            "{}{}",
            "é".repeat(accents),
            "x".repeat(length - 12 - 6 * accents)
        );
        json!({ "note": s })
    };
    assert!(check_data_size(&sized(MAX_DATA_JSON_LEN, 100)));
    assert!(!check_data_size(&sized(MAX_DATA_JSON_LEN + 1, 100)));
    assert!(check_data_size(&json!({})));
    assert!(check_data_size(&json!({ "e": "\u{1F600}".repeat(340) })));
    assert!(!check_data_size(&json!({ "e": "\u{1F600}".repeat(341) })));

    // check_text golden cases (`meeting.state.patches.py:573-574`)
    assert_eq!(check_text(&json!("ok"), 4000).unwrap(), "ok");
    assert!(check_text(&json!(""), 10).is_err());
    assert!(check_text(&json!(" \u{3000}"), 10).is_err());
    assert!(check_text(&Value::Null, 10).is_err());
    assert!(check_text(&json!(5), 10).is_err());
    assert!(check_text(&json!("é".repeat(10)), 10).is_ok());
    assert!(check_text(&json!("é".repeat(11)), 10).is_err());
    assert!(check_text(&json!("\u{1F600}".repeat(10)), 10).is_ok());

    // CardItem::is_protected (`meeting.state.schema.py:209-215`)
    let base_item = CardItem {
        id: "it_1".to_owned(),
        card: "key_points".to_owned(),
        text: "Budget approved".to_owned(),
        status: "proposed".to_owned(),
        pinned: false,
        confirmed: false,
        revision: 1,
        evidence: vec!["sg_1".to_owned()],
        data: json!({}),
        author_type: "agent".to_owned(),
        author_id: Some("agent".to_owned()),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    assert!(!base_item.is_protected());
    assert!(
        CardItem {
            pinned: true,
            ..base_item.clone()
        }
        .is_protected()
    );
    assert!(
        CardItem {
            status: "edited".to_owned(),
            ..base_item.clone()
        }
        .is_protected()
    );
    assert!(
        CardItem {
            status: "confirmed".to_owned(),
            ..base_item.clone()
        }
        .is_protected()
    );
    assert!(
        CardItem {
            status: "removed".to_owned(),
            ..base_item.clone()
        }
        .is_protected()
    );
    assert!(
        CardItem {
            author_type: "system".to_owned(),
            author_id: Some("voice_command".to_owned()),
            ..base_item.clone()
        }
        .is_protected()
    );
    assert!(
        !CardItem {
            author_type: "system".to_owned(),
            author_id: Some("state_repair".to_owned()),
            ..base_item
        }
        .is_protected()
    );
}

#[test]
fn state_patches_op_script_validation_edges_parity() {
    let mut state = MeetingState::new("m_test", "Weekly Sync");
    let mut segs = vec![
        seg("sg_1", "mic", 0.0, 2.0, "Budget approved for Q3 launch"),
        seg("sg_2", "loopback", 2.0, 4.0, "Ship on Friday"),
        seg("sg_3", "mic", 4.0, 6.0, "Agreed"),
    ];

    // Malformed ops
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!("set_topic")
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "bogus"})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": 5})
        )
        .ok
    );

    // Agent evidence gates: string, >20, typed, empty rejected; 20 accepted
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "Bad", "evidence": "sg_1"})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "Many", "evidence": vec!["sg_1"; 21]})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "Typed", "evidence": [5]})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "Empty", "evidence": []})
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "Twenty", "evidence": vec!["sg_1"; 20]})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_topic", "text": "t".repeat(501), "evidence": ["sg_1"]})
        )
        .ok
    );

    // Title control chars & length cap; intent alias
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_title", "text": "bad\x01title"})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_title", "text": "a".repeat(201)})
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_title", "text": "  Vendor review  "})
        )
        .ok
    );
    assert_eq!(state.title, "Vendor review");

    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_meeting_intent", "text": " Decide the vendor "})
        )
        .ok
    );
    assert_eq!(state.meeting_brief, "Decide the vendor");
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_meeting_intent", "text": "x".repeat(2001)})
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "set_meeting_intent", "text": "é".repeat(2000)})
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "set_meeting_intent", "text": "Nope", "evidence": ["sg_1"]})
        )
        .ok
    );

    // Agent add_item: duplicate & fuzzy similarity, timeline start_s edges, text & data limits
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "key_points", "text": "Budget approved for the Q3 launch", "evidence": ["sg_1"]})).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "key_points", "text": "budget APPROVED for the q3 launch!!", "evidence": ["sg_1"]})).ok);
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "key_points", "text": "Budget approved", "evidence": ["sg_1"]})).ok);
    // Host can still add even when agent already proposed similar text
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Host, Some("h"), &json!({"op": "add_item", "card": "key_points", "text": "Budget approved for the Q3 launch"})).ok);

    // Timeline start_s validation
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({"op": "add_item", "card": "timeline", "text": "Missing", "evidence": ["sg_1"]})
        )
        .ok
    );
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "timeline", "text": "Kickoff", "data": {"start_s": "12.5"}, "evidence": ["sg_1"]})).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "timeline", "text": "Neg", "data": {"start_s": -1}, "evidence": ["sg_1"]})).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "timeline", "text": "Words", "data": {"start_s": "soon"}, "evidence": ["sg_1"]})).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "timeline", "text": "Flag", "data": {"start_s": true}, "evidence": ["sg_1"]})).ok);
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "add_item", "card": "timeline", "text": "Human beat"})
        )
        .ok
    );

    // Text length and non-object data validation
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "risks", "text": "x".repeat(MAX_ITEM_TEXT_LEN + 1), "evidence": ["sg_1"]})).ok);
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "risks", "text": "\u{1F600}".repeat(MAX_ITEM_TEXT_LEN), "evidence": ["sg_1"]})).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({"op": "add_item", "card": "risks", "text": "Bad data", "data": [1], "evidence": ["sg_1"]})).ok);

    // live_notes heading/start_s preservation & evidence union on update_item
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({
                "op": "add_item", "id": "it_n", "card": "live_notes", "text": "Note body",
                "data": {"heading": "Budget", "start_s": 41.0, "x": 1}, "evidence": ["sg_1"]
            })
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("a"),
            &json!({
                "op": "update_item", "id": "it_n", "base_revision": 1,
                "set": {"data": {"x": 2}}, "evidence": ["sg_2", "sg_1", "sg_3"]
            })
        )
        .ok
    );
    let note = state.find_item("it_n").expect("note");
    assert_eq!(note.data["heading"], "Budget");
    assert_eq!(note.data["start_s"], 41.0);
    assert_eq!(note.data["x"], 2);
    assert_eq!(note.evidence, vec!["sg_1", "sg_2", "sg_3"]);

    // Force update replaces data and evidence
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("sys"),
            &json!({
                "op": "update_item", "id": "it_n", "set": {"data": {"only": 1}},
                "evidence": ["sg_3"], "force": true
            })
        )
        .ok
    );
    let note2 = state.find_item("it_n").expect("note");
    assert!(note2.data.get("heading").is_none());
    assert_eq!(note2.evidence, vec!["sg_3"]);

    // pin / unpin
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "pin_item", "id": "it_n"})
        )
        .ok
    );
    assert!(state.find_item("it_n").unwrap().pinned);
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({"op": "unpin_item", "id": "it_n"})
        )
        .ok
    );
    assert!(!state.find_item("it_n").unwrap().pinned);

    // filter_notes_ops & live_note_ids (`meeting.state.patches.py:538-558`)
    assert_eq!(live_note_ids(&state), vec!["it_n"]);
    let known_notes: HashSet<String> = ["it_n".to_owned()].into_iter().collect();
    let kept = filter_notes_ops(
        &[
            json!({"op": "add_item", "card": "live_notes", "text": "keep"}),
            json!({"op": "add_item", "card": "key_points", "text": "drop"}),
            json!({"op": "update_item", "id": "it_n", "set": {"text": "keep"}}),
            json!({"op": "update_item", "id": "it_other", "set": {"text": "drop"}}),
            json!({"op": "set_topic", "text": "drop"}),
        ],
        Some(&known_notes),
    );
    assert_eq!(kept.len(), 2);

    // One-occurrence correction validation (`meeting.state.patches.py:450-492`)
    let valid_fp = segment_fingerprint("Entropic ships");
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Host, Some("h"), &json!({
        "op": "add_item", "card": "user_notes", "text": "Correction", "evidence": ["sg_1"],
        "data": {"kind": "occurrence_correction", "selected_text": "Entropic", "replacement": "Anthropic",
                 "occurrence_index": 0, "base_fingerprint": valid_fp}
    })).ok);
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "add_item", "card": "user_notes", "text": "Bad index", "evidence": ["sg_1"],
                "data": {"kind": "occurrence_correction", "selected_text": "a", "replacement": "b",
                         "occurrence_index": true, "base_fingerprint": valid_fp}
            })
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "add_item", "card": "user_notes", "text": "Big index", "evidence": ["sg_1"],
                "data": {"kind": "occurrence_correction", "selected_text": "a", "replacement": "b",
                         "occurrence_index": 1001, "base_fingerprint": valid_fp}
            })
        )
        .ok
    );
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Host, Some("h"), &json!({
        "op": "add_item", "card": "user_notes", "text": "Two segs", "evidence": ["sg_1", "sg_2"],
        "data": {"kind": "occurrence_correction", "selected_text": "a", "replacement": "b",
                 "occurrence_index": 0, "base_fingerprint": valid_fp}
    })).ok);

    // Questions: confidence thresholds, answer/reopen/dismiss (`meeting.state.patches.py:404-448`)
    let q_res = apply_single_op(
        &mut state,
        &mut segs,
        ActorType::Agent,
        Some("a"),
        &json!({
            "op": "ask_question", "text": "When do we ship?", "evidence": ["sg_1"]
        }),
    );
    assert!(q_res.ok);
    let qid = state.questions[0].id.clone();
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({
        "op": "resolve_question", "question_id": qid, "answer_text": "Low", "confidence": 0.39, "evidence": ["sg_2"]
    })).ok);
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({
        "op": "resolve_question", "question_id": qid, "answer_text": "Bool", "confidence": true, "evidence": ["sg_2"]
    })).ok);
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Agent, Some("a"), &json!({
        "op": "resolve_question", "question_id": qid, "answer_text": "Maybe Friday", "confidence": "0.5", "evidence": ["sg_2"]
    })).ok);
    assert_eq!(state.questions[0].status, "open");
    assert_eq!(
        state.questions[0].suggested_answer.as_deref(),
        Some("Maybe Friday")
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "answer_question", "question_id": qid, "answer_text": "Friday"
            })
        )
        .ok
    );
    assert_eq!(state.questions[0].status, "resolved");
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "reopen_question", "question_id": qid
            })
        )
        .ok
    );
    assert_eq!(state.questions[0].status, "open");

    // Custom reports op contract (`meeting.state.custom_reports.py:101-144`)
    assert!(apply_single_op(&mut state, &mut segs, ActorType::Host, Some("h"), &json!({
        "op": "request_custom_report", "report_id": "rep_1", "request": "  the commitments  "
    })).ok);
    // Second concurrent running report refused
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "request_custom_report", "report_id": "rep_2", "request": "another"
            })
        )
        .ok
    );
    // Ready without markdown refused
    assert!(!apply_single_op(&mut state, &mut segs, ActorType::System, Some("custom-report"), &json!({
        "op": "finish_custom_report", "report_id": "rep_1", "status": "ready", "markdown": "   "
    })).ok);
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("custom-report"),
            &json!({
                "op": "finish_custom_report", "report_id": "rep_1", "status": "ready",
                "title": "Commitments", "markdown": "# Commitments\n\n- Priya by Friday"
            })
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("h"),
            &json!({
                "op": "remove_custom_report", "report_id": "rep_1"
            })
        )
        .ok
    );

    // Fast state: highlight cap & segment-scoped citation invalidation (`meeting.fast_state.py`)
    let pulses: Vec<Value> = (0..1205)
        .map(|i| {
            json!(HighlightPulse {
                id: format!("p_{i}"),
                kind: "decision".to_owned(),
                text: format!("Pulse {i}"),
                segment_id: "sg_1".to_owned(),
                start_s: i as f64,
                confidence: 0.9,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            })
        })
        .collect();
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("live-signals"),
            &json!({
                "op": "publish_highlights", "pulses": pulses
            })
        )
        .ok
    );
    assert_eq!(state.highlights.len(), 1200);

    // Segment-scoped citation invalidation only invalidates items citing matching segment_ids
    let kp_id = state.cards["key_points"][0].id.clone();
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("citation-verifier"),
            &json!({
                "op": "citation_check", "item_id": kp_id, "supported": true, "score": 0.95
            })
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("citation-verifier"),
            &json!({
                "op": "invalidate_citations", "segment_ids": ["sg_9"]
            })
        )
        .ok
    );
    assert!(!state.citation_checks[&kp_id].invalidated);
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("citation-verifier"),
            &json!({
                "op": "invalidate_citations", "segment_ids": ["sg_1"]
            })
        )
        .ok
    );
    assert!(state.citation_checks[&kp_id].invalidated);

    // Deterministic repair drops dangling evidence & orphan checks
    let known_segs: HashSet<String> = ["sg_1".to_owned()].into_iter().collect();
    let repairs = repair_meeting_state(&mut state, &known_segs);
    assert!(repairs >= 1);
}

// ============================================================================
// 2. Corrections (`meeting.corrections.py`)
// ============================================================================

#[test]
fn corrections_fingerprint_simultaneous_terms_scoped_occurrence_and_vocabulary_parity() {
    // FNV-1a 64-bit fingerprint golden cases (`meeting.corrections.py:15-19, 81-87`)
    assert_eq!(segment_fingerprint(""), "fnv1a64:cbf29ce484222325");
    assert_eq!(segment_fingerprint("a"), "fnv1a64:af63dc4c8601ec8c");
    assert!(valid_segment_fingerprint(&segment_fingerprint(
        "hello world"
    )));
    assert!(valid_segment_fingerprint("fnv1a64:0123456789abcdef"));
    assert!(!valid_segment_fingerprint("fnv1a64:0123456789ABCDEF")); // uppercase rejected
    assert!(!valid_segment_fingerprint("fnv1a64:0123456789abcde")); // 15 hex
    assert!(!valid_segment_fingerprint("fnv1a64:0123456789abcdef0")); // 17 hex
    assert!(!valid_segment_fingerprint("fnv1a64:0123456789abcdeg")); // non-hex
    assert!(!valid_segment_fingerprint("fnv1a64:0123456789abcdef\n"));
    assert!(!valid_segment_fingerprint("FNV1A64:0123456789abcdef"));

    // Single-pass simultaneous replacement (`meeting.corrections.py:121-131`)
    assert_eq!(
        correct_text_simultaneous(
            "Entropic and ENTROPIC, entropic.",
            &[("entropic".into(), "Anthropic".into())]
        ),
        "Anthropic and Anthropic, Anthropic."
    );
    assert_eq!(
        correct_text_simultaneous(
            "entropically unentropic",
            &[("entropic".into(), "Anthropic".into())]
        ),
        "entropically unentropic"
    );
    // No chaining: a->b, b->c turns "a b" into "b c" (NOT "c c")
    assert_eq!(
        correct_text_simultaneous("a b", &[("a".into(), "b".into()), ("b".into(), "c".into())]),
        "b c"
    );
    // Longest match first: "open whisper" wins before "whisper"
    assert_eq!(
        correct_text_simultaneous(
            "open whisper uses whisper",
            &[
                ("a".into(), "b".into()),
                ("b".into(), "c".into()),
                ("open whisper".into(), "OpenWhisper".into()),
                ("whisper".into(), "Whisper".into()),
            ]
        ),
        "OpenWhisper uses Whisper"
    );
    // Non-word symbols: c++ and (fast)
    assert_eq!(
        correct_text_simultaneous(
            "we use c++ (fast)",
            &[
                ("c++".into(), "C++".into()),
                ("(fast)".into(), "quick".into())
            ]
        ),
        "we use C++ quick"
    );
    // Unicode case folding
    assert_eq!(
        correct_text_simultaneous("École et ÉCOLE", &[("école".into(), "École".into())]),
        "École et École"
    );

    // Scoped one-occurrence rules (`meeting.corrections.py:132-169`)
    let base = "Entropic ships Entropic today, entropic!";
    let base_fp = segment_fingerprint(base);
    assert_eq!(
        correct_segment_text(
            base,
            &[],
            &[OccurrenceRule {
                selected_text: "Entropic".to_owned(),
                replacement: "Acme".to_owned(),
                occurrence_index: 1,
                base_fingerprint: base_fp.clone(),
            }]
        ),
        "Entropic ships Acme today, entropic!"
    );

    // Term rules apply first, then scoped rule verified against post-term fingerprint
    let term_rule = TermCorrectionRule {
        id: "tc_1".to_owned(),
        heard: "entropic".to_owned(),
        replacement: "Anthropic".to_owned(),
        author: "host".to_owned(),
        evidence: vec![],
        created_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let after_terms = "Anthropic ships Anthropic today, Anthropic!";
    assert_eq!(
        apply_term_corrections(base, std::slice::from_ref(&term_rule)),
        after_terms
    );
    assert_eq!(
        correct_segment_text(
            base,
            std::slice::from_ref(&term_rule),
            &[OccurrenceRule {
                selected_text: "Anthropic".to_owned(),
                replacement: "Acme".to_owned(),
                occurrence_index: 2,
                base_fingerprint: segment_fingerprint(after_terms),
            }]
        ),
        "Anthropic ships Anthropic today, Acme!"
    );
    // Stale fingerprint against pre-term text does NOT apply
    assert_eq!(
        correct_segment_text(
            base,
            &[term_rule],
            &[OccurrenceRule {
                selected_text: "Entropic".to_owned(),
                replacement: "Acme".to_owned(),
                occurrence_index: 0,
                base_fingerprint: base_fp,
            }]
        ),
        after_terms
    );

    // Underscore is a word char ("un_entropic entropic" -> only second matches)
    let u_text = "un_entropic entropic";
    assert_eq!(
        correct_segment_text(
            u_text,
            &[],
            &[OccurrenceRule {
                selected_text: "entropic".to_owned(),
                replacement: "X".to_owned(),
                occurrence_index: 0,
                base_fingerprint: segment_fingerprint(u_text),
            }]
        ),
        "un_entropic X"
    );

    // vocabulary_terms & vocabulary_hint (`meeting.corrections.py:170-182`)
    let mk_rule = |h: &str, r: &str| TermCorrectionRule {
        id: format!("tc_{h}"),
        heard: h.to_owned(),
        replacement: r.to_owned(),
        author: "host".to_owned(),
        evidence: vec![],
        created_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let vocab_rules = vec![
        mk_rule("entropic", "Anthropic"),
        mk_rule("antropic", "anthropic"), // case-insensitive duplicate dropped
        mk_rule("cloud", "Claude"),
    ];
    assert_eq!(
        vocabulary_terms(&vocab_rules, 12, 160),
        vec!["Anthropic", "Claude"]
    );
    assert_eq!(vocabulary_hint(&vocab_rules), "Anthropic, Claude.");
    assert_eq!(
        vocabulary_terms(
            &[
                mk_rule("a", &"x".repeat(79)),
                mk_rule("b", &"y".repeat(79)),
                mk_rule("c", "z")
            ],
            12,
            160
        )
        .len(),
        2 // 79 + 2 + 79 = 160; adding ", z" exceeds 160
    );
}

// ============================================================================
// 3. Agent: installed drivers prefix, tool_policy, prompts, scheduler
//    (`meeting.agent.{installed.drivers,scheduler,tool_policy,prompts}.py`, `meeting.reinsight.py`)
// ============================================================================

#[tokio::test]
async fn agent_drivers_tool_policy_prompts_and_scheduler_parity() {
    // Core selection mapping (`a26-native-agent-loop`)
    for native in ["pi", "opencode", "direct", "openwhisper", ""] {
        assert_eq!(
            resolve_agent_core_selection(native),
            AgentCoreSelection::Native
        );
    }
    assert_eq!(
        resolve_agent_core_selection("claude_code"),
        AgentCoreSelection::Installed("claude_code".to_owned())
    );
    assert_eq!(
        resolve_agent_core_selection("codex"),
        AgentCoreSelection::Installed("codex".to_owned())
    );
    assert_eq!(
        resolve_agent_core_selection("opencode_cli"),
        AgentCoreSelection::Installed("opencode_cli".to_owned())
    );

    // Exact 5 meeting tools + noop probe
    let tools = meeting_function_tools();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert_eq!(names, MEETING_TOOL_NAMES);
    assert_eq!(mcp_meeting_tool_definitions().len(), 5);
    assert_eq!(noop_function_tool()["function"]["name"], "noop");

    // InstalledAgentCore emits agent-specific MCP prefixes (`meeting.agent.installed.drivers.py`)
    for (agent_id, expected_prefix) in [
        ("claude_code", "mcp__openwhisper__patch_state"),
        ("opencode_cli", "openwhisper_patch_state"),
        ("codex", "patch_state"),
    ] {
        let runner = Arc::new(FakeAgentRunner::new());
        runner.register_agent(ow_ai::agents::InstalledAgent {
            id: agent_id.to_owned(),
            path: std::path::PathBuf::from(agent_id),
            version: "2.1.0".to_owned(),
            account: "pro".to_owned(),
            signed_in: Some(true),
            problem: String::new(),
        });
        runner.push_outcome(PassOutcome {
            ok: true,
            text: "Done.".to_owned(),
            error: String::new(),
            usage: json!({ "total_tokens": 10 }),
            canceled: false,
        });
        let core = InstalledAgentCore::new(
            agent_id,
            "",
            "medium",
            Arc::clone(&runner) as Arc<dyn ow_ai::agents::InstalledAgentRunner>,
        );
        core.initialize().await.expect("init installed");
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("m_drv", "Sync"),
            None,
        ));
        let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            agent_id,
            Arc::new(DisabledReadSources),
        ));
        let res = core
            .run_pass(
                CheckpointPayload {
                    request_id: "r1".to_owned(),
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
        assert!(res.ok);
        let reqs = runner.recorded_requests();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].system_prompt.contains(expected_prefix),
            "{agent_id} system prompt should name {expected_prefix}"
        );
    }

    // Tool policy: evidence prefix & 1-char typo repair + foreign ref stripping (`meeting.agent.tool_policy.py`)
    let known: HashSet<String> = [
        "sg_5f2c721de88ac0aa2321".to_owned(),
        "sg_e991e94d6decd27d036a".to_owned(),
        "sg_025f2c0b2c30e3e8dcb3".to_owned(),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        sanitize_evidence_ids(
            &[
                "sg_e991e94d6decd27d03".to_owned(), // truncated prefix -> repaired
                "sg_025f2c0b2c30e3e8dcb4".to_owned(), // 1-char typo -> repaired
                "past:m_old:sg_1".to_owned(),       // stripped
                "file:notes.md".to_owned(),         // stripped
                "sg_completely_unknown".to_owned(), // stripped
            ],
            &known
        ),
        vec![
            "sg_e991e94d6decd27d036a".to_owned(),
            "sg_025f2c0b2c30e3e8dcb3".to_owned()
        ]
    );

    // StoreToolHost limit parsing & revoked-agent read denial (`a29-revoked-agent-reads`)
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_tp", "TP"),
        None,
    ));
    let sources = Arc::new(RecordingSources::new());
    let host = StoreToolHost::new(
        Arc::clone(&store),
        "agent",
        Arc::clone(&sources) as Arc<dyn ReadSourceProvider>,
    );
    host.execute_tool(
        "search_past_meetings",
        &json!({"query": "budget", "meeting_id": "  m_old  ", "limit": "7"}),
    );
    host.execute_tool(
        "search_context_files",
        &json!({"query": "roadmap", "relative_path": "plan.md", "limit": 3.9}),
    );
    host.execute_tool("search_past_meetings", &json!({"query": "x", "limit": -2}));
    host.execute_tool(
        "search_past_meetings",
        &json!({"query": "x", "limit": true}),
    );
    host.execute_tool(
        "search_past_meetings",
        &json!({"query": "x", "limit": "many"}),
    );
    {
        let calls = sources.calls.lock().unwrap();
        assert_eq!(
            calls[0],
            (
                "search_past_meetings".into(),
                "budget".into(),
                Some("m_old".into()),
                7
            )
        );
        assert_eq!(
            calls[1],
            (
                "search_context_files".into(),
                "roadmap".into(),
                Some("plan.md".into()),
                3
            )
        );
        assert_eq!(calls[2].3, 1); // -2 clamped to 1
        assert_eq!(calls[3].3, 10); // bool ignored -> default 10
        assert_eq!(calls[4].3, 10); // non-numeric -> default 10
    }
    host.revoke();
    let denied_past = host.execute_tool("search_past_meetings", &json!({"query": "budget"}));
    assert!(!denied_past.ok);
    assert_eq!(denied_past.payload["disabled"], true);
    assert_eq!(denied_past.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);
    let denied_ctx = host.execute_tool("search_context_files", &json!({"query": "budget"}));
    assert!(!denied_ctx.ok);
    assert_eq!(denied_ctx.payload["text"], REVOKED_AGENT_SOURCES_MESSAGE);

    // Prompts & charter rendering (`meeting.agent.prompts.py`)
    assert!(copilot_system_prompt(false).contains("Meeting Intelligence Copilot"));
    assert!(copilot_system_prompt(true).contains("Meeting Note Taker"));
    let s1 = seg("sg_a1", "mic", 12.5, 14.0, "  Hello world  ");
    assert_eq!(
        format_segment_line(&s1),
        "[00:12 | sg_a1 | t=12.5s] Me: Hello world"
    );
    let st = MeetingState::new("m_p", "Roadmap Sync");
    assert!(render_compact_state(&st).contains("Roadmap Sync"));
    assert!(
        build_checkpoint_prompt(&st, std::slice::from_ref(&s1), Some("Use bullets"))
            .contains("Use bullets")
    );
    assert!(build_polish_prompt(&st, std::slice::from_ref(&s1)).contains("revise_segment_text"));
    let consol = build_consolidation_prompt(
        &st,
        &[s1],
        &[ReportView::Ribbon, ReportView::Brief, ReportView::Signal],
    );
    assert!(consol.contains("Ribbon") && consol.contains("Brief") && consol.contains("Signal"));

    // Scheduler: watermark seeding, failure backoff/offline, backup switch, local-only topic judge
    let sched_store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_sc", "Sched"),
        None,
    ));
    sched_store
        .append_segments(vec![
            seg("sg_1", "mic", 0.0, 2.0, "Off-record speech"),
            seg("sg_2", "mic", 2.0, 4.0, "Still off-record"),
        ])
        .expect("append");
    let primary_core = Arc::new(StubCore::new(vec![
        Some("err1".to_owned()),
        Some("err2".to_owned()),
    ]));
    // Pass a CLOUD judge — scheduler MUST reject it (`a29-local-meeting-judgments`)
    let cloud_judge: Arc<dyn FastJudge> = Arc::new(FixedJudge {
        local: false,
        score: 0.99,
    });
    let sched = CheckpointScheduler::new(
        Arc::clone(&sched_store),
        primary_core,
        Arc::new(DisabledReadSources),
        Some(cloud_judge),
        SchedulerConfig {
            min_segments_per_checkpoint: 1,
            min_interval: Duration::from_millis(0),
            max_consecutive_failures: 2,
            report_views: vec![ReportView::Brief],
        },
    );
    // Cloud judge is filtered out -> detect_topic_shift returns false
    assert!(
        !sched
            .detect_topic_shift(&sched_store.segments(), "old")
            .await
    );
    // Watermark seeding advances past off-record segments (`a24-insights-on-after-approval`)
    assert_eq!(sched.seed_watermark_to_current(), 2);
    assert!(sched.pending_segments().is_empty());

    // Add new segment after opt-in; two failures mark scheduler offline; backup switch recovers
    sched_store
        .append_segments(vec![seg("sg_3", "mic", 5.0, 7.0, "Now opted in")])
        .expect("append 3");
    assert_eq!(sched.pending_segments().len(), 1);
    let r1 = sched.run_checkpoint(true, None, None).await.expect("r1");
    assert!(!r1.ok);
    assert!(sched.health().online);
    let r2 = sched.run_checkpoint(true, None, None).await.expect("r2");
    assert!(!r2.ok);
    assert!(!sched.health().online);
    assert_eq!(sched.health().consecutive_failures, 2);

    let backup_core = Arc::new(StubCore::new(vec![None]));
    sched.switch_to_backup(backup_core, false);
    assert!(sched.health().online);
    assert!(sched.health().using_backup);
    let r3 = sched.run_checkpoint(true, None, None).await.expect("r3");
    assert!(r3.ok);
    assert_eq!(sched.health().delivered_seq, 3);
}

// ============================================================================
// 4. Custom reports (`meeting.custom_report.py`)
// ============================================================================

#[test]
fn archived_report_writers_preserve_newer_edits_and_never_revive_deleted_jobs() {
    use ow_meeting::intel::reports::{fail_report, request_report, submit_external};

    let repo = Arc::new(MeetingsRepository::new(Database::in_memory().unwrap()));
    let id = "m_report_race";
    MeetingStateStore::new(MeetingState::new(id, "Planning"), Some(repo.clone()))
        .ensure_persisted(None, None)
        .unwrap();
    let open = || MeetingStateStore::open_from_db(repo.clone(), id).unwrap();
    let writer = open();
    let competing = open();
    let job = request_report(&writer, "Next steps").unwrap();
    assert!(request_report(&competing, "Another request").is_err());

    let editor = open();
    let edit = json!({"op":"set_topic", "text":"Changed while waiting"});
    assert!(editor.apply(ActorType::Host, None, &[edit])[0].ok);
    repo.end_meeting(id, None).unwrap();
    let completed = repo.get(id).unwrap().unwrap();
    submit_external(&writer, &job, "", "", "# Plan", None).unwrap();
    let saved = open().snapshot();
    assert_eq!(saved.topic, "Changed while waiting");
    assert_eq!(saved.custom_reports[0].markdown, "# Plan");
    assert_eq!(saved.seq, 3);
    assert_eq!(repo.get(id).unwrap().unwrap().ended_at, completed.ended_at);
    assert_eq!(saved.status, "completed");

    let pending = request_report(&writer, "Second request").unwrap();
    let delete = json!({"op":"remove_custom_report", "id":pending});
    assert!(open().apply(ActorType::Host, None, &[delete])[0].ok);
    assert!(submit_external(&writer, &pending, "", "", "# Late", None).is_err());
    fail_report(&writer, &pending);
    assert_eq!(open().snapshot().custom_reports, saved.custom_reports);

    let pending = request_report(&writer, "Third request").unwrap();
    submit_external(&open(), &pending, "", "", "# Already done", None).unwrap();
    fail_report(&writer, &pending);
    assert_eq!(
        open().snapshot().custom_reports[1].markdown,
        "# Already done"
    );
}

#[tokio::test]
async fn custom_report_markdown_cleaning_title_and_runner_parity() {
    // Paired code fences unwrapped; unclosed fence preserved (`meeting.custom_report.py:338-356`)
    assert_eq!(
        clean_report_and_title("```markdown\n# Pricing brief\n\nbody\n```", "summarize"),
        (
            "Pricing brief".to_owned(),
            "# Pricing brief\n\nbody".to_owned()
        )
    );
    assert_eq!(
        clean_report_and_title("```\n# Brief\n```  ", "ask"),
        ("Brief".to_owned(), "# Brief".to_owned())
    );
    let (title_unclosed, body_unclosed) =
        clean_report_and_title("```markdown\n# Brief\nunclosed", "fallback");
    assert!(body_unclosed.starts_with("```markdown"));
    assert_eq!(title_unclosed, "Brief");

    // Non-H1 headings do not become title; whitespace collapsed in fallback
    assert_eq!(
        clean_report_and_title(
            "## Second level\n#NoSpace\n# ",
            "  many   spaced\twords\n here  "
        )
        .0,
        "many spaced words here"
    );
    assert_eq!(clean_report_and_title("", &"r".repeat(100)).0.len(), 78);
    assert_eq!(
        clean_report_and_title(&"x".repeat(60_010), "ask").1.len(),
        60_000
    );

    // Runner end-to-end with MockLlmClient + request validation
    let store = MeetingStateStore::new(MeetingState::new("m_rep", "Vendor Renewal"), None);
    store
        .append_segments(vec![seg(
            "sg_1",
            "mic",
            0.0,
            4.0,
            "Hold pricing at twelve percent.",
        )])
        .expect("append");
    assert!(render_report_corpus(&store.snapshot(), &store.segments()).contains("Hold pricing"));

    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_completion(Ok(TextResult {
        text: "```markdown\n# Commitments\n\n- Hold at 12%\n```".to_owned(),
        tool_calls: vec![],
        assistant_message: Value::Null,
        usage: None,
        finish_reason: "stop".to_owned(),
    }));
    let runner = CustomReportRunner::new(
        mock_llm as Arc<dyn TextLlmClient>,
        builtin_profile("openai").unwrap(),
        "sk-test",
        "gpt-4o-mini",
    );
    assert!(runner.generate(&store, "   ").await.is_err());
    assert!(runner.generate(&store, &"x".repeat(2001)).await.is_err());
    let outcome = runner
        .generate(&store, "every commitment")
        .await
        .expect("generate report");
    assert_eq!(outcome.status, "ready");
    assert_eq!(outcome.title, "Commitments");
    assert_eq!(outcome.markdown, "# Commitments\n\n- Hold at 12%");
}

// ============================================================================
// 5. Capture, resampling, surround mix & spool (`meeting.capture.spool.py`)
// ============================================================================

#[test]
fn capture_resample_surround_mix_clock_and_spool_parity() {
    // Resampling across all rates from `meeting.capture.spool.py:209-225`
    let saw_44k: Vec<f32> = saw_signal_i16(4410, 6000, 641)
        .into_iter()
        .map(|s| f32::from(s) / 32_768.0)
        .collect();
    let resampled_44k = resample_to_16k(&saw_44k, 44_100);
    assert_eq!(resampled_44k.len(), 1600);

    let saw_48k: Vec<f32> = saw_signal_i16(4800, 30_000, 3001)
        .into_iter()
        .map(|s| f32::from(s) / 32_768.0)
        .collect();
    assert_eq!(resample_to_16k(&saw_48k, 48_000).len(), 1600);
    assert_eq!(resample_to_16k(&saw_48k[..1600], 16_000).len(), 1600);
    assert_eq!(resample_to_16k(&saw_48k[..800], 8_000).len(), 1600);
    assert_eq!(resample_to_16k(&[0.5], 44_100).len(), 1);
    assert!(resample_to_16k(&[], 44_100).is_empty());
    assert!(resample_to_16k(&[0.1, 0.2], 0).is_empty());

    // Surround ITU-R BS.775 downmix (`a25-loopback-surround-mix`, `a25-stereo-fallback-for-surround-only`)
    let quad = mix_loopback_to_mono(&[0.4, 0.4, 0.5, 0.5], 4);
    assert!((quad[0] - (0.4 + 0.5 * std::f32::consts::FRAC_1_SQRT_2)).abs() < 1e-5);
    let ch71 = mix_loopback_to_mono(&[0.0, 0.0, 0.0, 1.0, 0.4, 0.4, 0.4, 0.4], 8);
    assert!((ch71[0] - 0.4 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    assert!(should_try_stereo_loopback_fallback(4));
    assert!(should_try_stereo_loopback_fallback(8));
    assert!(!should_try_stereo_loopback_fallback(2));

    // Clock pause/resume
    let mut clock = MeetingClock::start_now();
    assert!(!clock.is_paused());
    clock.pause();
    assert!(clock.is_paused());
    clock.resume();
    assert!(!clock.is_paused());

    // Dual-channel spool round-trip
    let tmp = tempdir().expect("tmp");
    let spool = MeetingSpool::open(tmp.path(), "m_spool", "Spool Test", false).expect("open");
    let tone: Vec<f32> = (0..16_000)
        .map(|i| 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin())
        .collect();
    let c1 = spool
        .write_chunk(&AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: tone.clone(),
            start_s: 0.0,
            end_s: 1.0,
        })
        .expect("write mic");
    spool.mark_chunk_committed(&c1.id).expect("commit");
    let (mic_wav, lb_wav) = spool.finalize().expect("finalize");
    assert!(mic_wav.is_some());
    assert!(lb_wav.is_none());
    let (samples, rate) = read_wav_pcm16(mic_wav.as_ref().unwrap()).expect("read wav");
    assert_eq!(rate, TARGET_SAMPLE_RATE);
    assert_eq!(samples.len(), 16_000);
    assert_eq!(spool.manifest().status, "finalized");
    assert!(spool.manifest().chunks[0].committed);
}

// ============================================================================
// 6. Export (`meeting.export.{markdown,bulk,transcript_txt}.py`, `meeting.time_utils.py`)
// ============================================================================

#[test]
fn export_clock_demote_headings_markdown_txt_sanitize_and_bulk_zip_parity() {
    // format_elapsed & format_mmss (`meeting.export.transcript_txt.py:143-145`)
    assert_eq!(format_elapsed(0.0), "00:00");
    assert_eq!(format_elapsed(5.0), "00:05");
    assert_eq!(format_elapsed(59.999), "00:59");
    assert_eq!(format_elapsed(60.0), "01:00");
    assert_eq!(format_elapsed(3599.0), "59:59");
    assert_eq!(format_elapsed(3600.0), "1:00:00");
    assert_eq!(format_elapsed(3725.9), "1:02:05");
    assert_eq!(format_elapsed(360_000.0), "100:00:00");
    assert_eq!(format_elapsed(-5.0), "00:00");
    assert_eq!(format_elapsed(f64::NAN), "00:00");
    assert_eq!(format_elapsed(f64::INFINITY), "00:00");
    assert_eq!(format_mmss(3725.9), "62:05");
    assert_eq!(format_mmss(-1.0), "00:00");

    // demote_headings golden cases (`meeting.export.markdown.py:281-291`)
    assert_eq!(
        demote_headings("# a\n\n```\n# not a heading\n```\n\n###### deep", 3),
        "#### a\n\n```\n# not a heading\n```\n\n###### deep"
    );
    assert_eq!(
        demote_headings("# a\n## b\n### c\n#### d", 3),
        "#### a\n##### b\n###### c\n###### d"
    );
    assert_eq!(
        demote_headings("#nospace\n  # indented\n#\ttab\n####### seven\n#", 3),
        "#nospace\n  # indented\n####\ttab\n####### seven\n#"
    );
    assert_eq!(
        demote_headings("~~~\n# in tilde\n```\n# still in\n~~~\n# out", 3),
        "~~~\n# in tilde\n```\n# still in\n~~~\n#### out"
    );
    assert_eq!(
        demote_headings("  ```python\n# comment\n  ```\n# Heading", 2),
        "  ```python\n# comment\n  ```\n### Heading"
    );
    assert_eq!(
        demote_headings("# a\r\n## b\rlast\n", 0),
        "# a\r\n## b\rlast\n"
    );
    assert_eq!(demote_headings("# a", 5), "###### a");
    assert_eq!(demote_headings("", 3), "");

    // sanitize_filename golden cases (`meeting.export.bulk.py:214-225`)
    assert_eq!(sanitize_filename("Q3 / Roadmap?"), "Q3_Roadmap");
    assert_eq!(
        sanitize_filename("  Spaced   out\ttitle  "),
        "Spaced_out_title"
    );
    assert_eq!(
        sanitize_filename("--__..Dots and dashes..__--"),
        "Dots_and_dashes"
    );
    assert_eq!(sanitize_filename("!!!"), "meeting");
    assert_eq!(sanitize_filename(""), "meeting");
    assert!(sanitize_filename(&"x".repeat(80)).len() <= 64);

    // Markdown & TXT export omit removed items, dismissed questions, blank segments, and failed reports
    let mut state = MeetingState::new("m_exp", "Planning Sync");
    state.cards.get_mut("user_notes").unwrap().push(CardItem {
        id: "it_gone".to_owned(),
        card: "user_notes".to_owned(),
        text: "scratch".to_owned(),
        status: "removed".to_owned(),
        pinned: false,
        confirmed: false,
        revision: 1,
        evidence: vec![],
        data: json!({}),
        author_type: "host".to_owned(),
        author_id: None,
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    state.custom_reports.push(CustomReportRecord {
        id: "rep_1".to_owned(),
        request: "commitments".to_owned(),
        title: "Commitments".to_owned(),
        status: "ready".to_owned(),
        markdown: "# Top\n\n```\n# Code\n```".to_owned(),
        error: None,
        sources: vec![],
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    state.custom_reports.push(CustomReportRecord {
        id: "rep_2".to_owned(),
        request: "failed".to_owned(),
        title: "Failed".to_owned(),
        status: "failed".to_owned(),
        markdown: "partial".to_owned(),
        error: Some("err".to_owned()),
        sources: vec![],
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    let segs = vec![
        seg("sg_1", "mic", 5.0, 8.0, " Welcome everyone "),
        seg("sg_2", "mic", 9.0, 10.0, "   "),
    ];
    let md = export_meeting(ExportFormat::Markdown, &state, &segs).expect("md");
    assert!(!md.contains("scratch"));
    assert!(!md.contains("partial"));
    assert!(md.contains("#### Top"));
    assert!(md.contains("```\n# Code\n```"));
    assert!(md.contains("[00:05] **Me:** Welcome everyone"));
    assert!(!md.contains("[00:09]"));

    let txt = export_meeting(ExportFormat::Txt, &state, &segs).expect("txt");
    assert!(txt.contains("[00:00:05] Me: Welcome everyone"));
    assert!(!txt.contains("[00:00:09]"));

    let tmp = tempdir().expect("tmp");
    let zip_path = tmp.path().join("bulk.zip");
    assert_eq!(
        export_bulk_zip(&[(state, segs)], ExportFormat::Markdown, &zip_path).expect("zip"),
        1
    );
}

// ============================================================================
// 7. EndRun, Finalization, Refinalize (`meeting.end_run.py`, `meeting.refinalize.py`)
// ============================================================================

#[tokio::test]
async fn end_run_parakeet_wording_polish_blocks_and_refinalize_gates_parity() {
    // `a24-redecode-parakeet-wording` & `a24-speaker-pass-desktop-only`
    let mut run = EndRun::plan(&FinalizationPlanOptions {
        engine_name: "Parakeet".to_owned(),
        redecode_enabled: true,
        cloud_insights_enabled: true,
        highlights_enabled: true,
        insight_review_enabled: true,
    });
    let redecode_step = run
        .document()
        .steps
        .iter()
        .find(|s| s.key == "redecode")
        .unwrap();
    assert_eq!(
        redecode_step.detail,
        "High-accuracy full session Parakeet decode"
    );
    let speaker_step = run
        .document()
        .steps
        .iter()
        .find(|s| s.key == "speaker_id")
        .unwrap();
    assert_eq!(speaker_step.status, "skipped");

    // Non-fatal failure -> incomplete; state_finalize failure -> failed
    run.set_step(
        FinalizationStepKey::CleanupReport,
        "failed",
        "Offline",
        None,
    );
    assert_eq!(run.finish(None).status, "incomplete");
    run.set_step(
        FinalizationStepKey::StateFinalize,
        "failed",
        "DB write error",
        None,
    );
    assert_eq!(run.finish(None).status, "failed");

    // Polish blocks window invariants
    let long_segs: Vec<StoredSegment> = (0..180)
        .map(|i| {
            seg(
                &format!("sg_{i:03}"),
                "mic",
                i as f64,
                (i + 1) as f64,
                &"a".repeat(120),
            )
        })
        .collect();
    let blocks = polish_blocks(&long_segs);
    assert!(blocks.len() >= 3);
    for block in &blocks {
        assert!(block.len() <= POLISH_MAX_SEGMENTS);
        let chars: usize = block.iter().map(|s| s.text.chars().count()).sum();
        assert!(chars <= POLISH_MAX_TEXT_CHARS);
    }

    // summary_stats
    let mut state = MeetingState::new("m_st", "Stats");
    let mut dummy = long_segs.clone();
    apply_single_op(
        &mut state,
        &mut dummy,
        ActorType::Host,
        Some("h"),
        &json!({"op": "add_item", "card": "decisions", "text": "Go"}),
    );
    let stats = summary_stats(&state, &long_segs[..3]);
    assert_eq!(stats.segments, 3);
    assert_eq!(stats.decisions, 1);

    // RefinalizeCoordinator: busy refusal, backup gate, desktop-only speaker pass, fresh consent
    let coord = RefinalizeCoordinator::new();
    let claim = coord.claim("m_1").expect("first claim");
    assert!(coord.is_busy("m_1"));
    let busy_err = coord.claim("m_1").err().expect("busy").to_string();
    assert!(busy_err.contains(FINALIZATION_BUSY_MSG));
    drop(claim);

    coord.set_backup_in_progress(true);
    assert!(coord.claim("m_1").is_err());
    coord.set_backup_in_progress(false);

    // Saved openai speaker backend reads as local (`a10-openai-speakers-read-local`, `a30-dashboard-speakers-local`)
    let mut settings = AppSettings::default();
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );
    assert!(coord.rerun_speakers(&settings, "m_1", true).is_err());
    assert!(coord.rerun_speakers(&settings, "m_1", false).is_err());

    // rerun_insights requires fresh approval for remote destinations (`a30-dashboard-fresh-approval`)
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let store =
        MeetingStateStore::new(MeetingState::new("m_rer", "Rerun"), Some(Arc::clone(&repo)));
    store
        .ensure_persisted(None, Some("parakeet"))
        .expect("persist");
    store
        .append_segments(vec![seg("sg_1", "mic", 0.0, 2.0, "Budget approved")])
        .expect("seg");
    let dest = ConsentDestination::builtin_llm("openrouter", "OpenRouter", "openrouter/free", true);
    let err = coord
        .rerun_insights(
            Arc::clone(&repo),
            "m_rer",
            &dest,
            &DenyAllConsentGate,
            true,
            Arc::new(StubCore::new(vec![None])),
            Arc::new(DisabledReadSources),
            false,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("AI insights stay off"));
}

// ============================================================================
// 8. Knowledge folder, Recall, Semantic search (`meeting.context_folder.py`,
//    `meeting.recall.py`, `meeting.semantic_search.py`)
// ============================================================================

#[tokio::test]
async fn knowledge_folder_recall_and_local_semantic_search_parity() {
    // Plain-text decoding (`meeting.context_folder.py:146-158`)
    assert_eq!(
        extract_plain_bytes(b"budget notes").unwrap(),
        "budget notes"
    );
    assert_eq!(
        extract_plain_bytes(b"\xef\xbb\xbfbom budget").unwrap(),
        "bom budget"
    );
    assert_eq!(
        extract_plain_bytes("café budget".as_bytes()).unwrap(),
        "café budget"
    );
    assert_eq!(
        extract_plain_bytes(b"caf\xe9 budget").unwrap(),
        "café budget"
    );
    assert!(extract_plain_bytes(b"budget \x00\xff binary").is_err());
    assert_eq!(
        extract_plain_bytes(b"line\r\nbreaks\r\n").unwrap(),
        "line\nbreaks\n"
    );

    // Foreign sg_... ID sanitization (`meeting.context_folder.py:143-145`, `meeting.recall.py:110`)
    assert_eq!(sanitize_foreign_segment_ids("sg_abcdef"), "[segment-ref]");
    assert_eq!(sanitize_foreign_segment_ids("sg_abcde"), "sg_abcde"); // only 5 hex chars
    assert_eq!(sanitize_foreign_segment_ids("xsg_abcdef12"), "xsg_abcdef12");
    assert_eq!(
        sanitize_foreign_segment_ids("see sg_ABCDEF123 and sg_00ff00."),
        "see [segment-ref] and [segment-ref]."
    );

    // Safe join, hidden/node_modules/venv filtering, OOXML indexing (`meeting.context_folder.py`)
    let tmp = tempdir().expect("tmp");
    let vault = tmp.path().join("vault");
    std::fs::create_dir_all(vault.join("Projects")).unwrap();
    std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
    std::fs::create_dir_all(vault.join("node_modules/pkg")).unwrap();
    std::fs::create_dir_all(vault.join("venv/lib")).unwrap();
    std::fs::create_dir_all(vault.join("Venv2")).unwrap();
    std::fs::write(tmp.path().join("outside.md"), "outside budget").unwrap();
    std::fs::write(
        vault.join("Projects/plan.md"),
        "Budget review with sg_abcdef123456",
    )
    .unwrap();
    std::fs::write(vault.join(".obsidian/app.md"), "hidden budget").unwrap();
    std::fs::write(vault.join(".hidden.md"), "dot file budget").unwrap();
    std::fs::write(vault.join("node_modules/pkg/readme.md"), "dep budget").unwrap();
    std::fs::write(vault.join("venv/lib/site.md"), "venv budget").unwrap();
    std::fs::write(vault.join("Venv2/ok.md"), "ordinary folder budget").unwrap();
    std::fs::write(vault.join("image.png"), "budget in image").unwrap();
    write_zip_entries(
        &vault.join("memo.docx"),
        &[(
            "word/document.xml",
            "<w:document><w:body><w:p><w:t>Quarterly budget memo</w:t></w:p></w:body></w:document>",
        )],
    );

    let index = KnowledgeFolderIndex::new(&vault);
    assert!(index.safe_resolve("Projects/plan.md").is_ok());
    assert!(index.safe_resolve("Projects\\plan.md").is_ok());
    assert!(index.safe_resolve("../outside.md").is_err());
    assert!(index.safe_resolve("/note.md").is_err());
    assert!(index.safe_resolve("~/note.md").is_err());
    assert!(index.safe_resolve(".obsidian/app.md").is_err());
    assert!(index.safe_resolve(".hidden.md").is_err());
    assert!(index.safe_resolve("node_modules/pkg/readme.md").is_err());
    assert!(index.safe_resolve("venv/lib/site.md").is_err());
    assert!(index.safe_resolve("").is_err());

    let hits = index.search("budget", 10).expect("search");
    let rels: Vec<&str> = hits.iter().map(|h| h.relative_path.as_str()).collect();
    assert!(rels.contains(&"Projects/plan.md"));
    assert!(rels.contains(&"Venv2/ok.md"));
    assert!(rels.contains(&"memo.docx"));
    assert!(!rels.iter().any(|p| p.contains(".obsidian")
        || p.contains(".hidden")
        || p.contains("node_modules")
        || p.starts_with("venv/")
        || p.ends_with(".png")));
    let plan_hit = hits
        .iter()
        .find(|h| h.relative_path == "Projects/plan.md")
        .unwrap();
    assert!(!plan_hit.excerpt.contains("sg_abcdef123456"));

    // Past-meeting recall + local-only semantic search (`meeting.recall.py`, `meeting.semantic_search.py`, `a30-dashboard-local-judgments`)
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    repo.create(NewMeeting {
        id: Some("m_past".to_owned()),
        title: "Review sg_abcdef123456".to_owned(),
        ..Default::default()
    })
    .unwrap();
    repo.add_segment(NewMeetingSegment {
        id: Some("sg_old1".to_owned()),
        meeting_id: "m_past".to_owned(),
        seq: 1,
        channel: Some("mic".to_owned()),
        start_ms: 0,
        end_ms: 2000,
        text: "We adopted the budget see sg_deadbeef9999".to_owned(),
        speaker_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        confidence: None,
    })
    .unwrap();
    repo.create(NewMeeting {
        id: Some("m_live".to_owned()),
        title: "Live Meeting".to_owned(),
        ..Default::default()
    })
    .unwrap();
    repo.add_segment(NewMeetingSegment {
        id: Some("sg_live1".to_owned()),
        meeting_id: "m_live".to_owned(),
        seq: 1,
        channel: Some("mic".to_owned()),
        start_ms: 0,
        end_ms: 2000,
        text: "Live budget talk".to_owned(),
        speaker_id: None,
        speaker_label: Some("Me".to_owned()),
        speaker_pinned: false,
        confidence: None,
    })
    .unwrap();

    let recall = Arc::new(MeetingRecallService::new(Arc::clone(&repo)));
    let combined = CombinedReadSources::new("m_live", Some(Arc::clone(&recall)), Some(index));
    let past_res = combined.search_past_meetings("budget", None, 10);
    let past_hits = past_res["hits"].as_array().unwrap();
    assert_eq!(past_hits.len(), 1);
    assert_eq!(past_hits[0]["meeting_id"], "m_past"); // m_live excluded
    assert!(
        !past_hits[0]["meeting_title"]
            .as_str()
            .unwrap()
            .contains("sg_abcdef123456")
    );
    assert!(
        !past_hits[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("sg_deadbeef9999")
    );
    assert!(
        combined.search_past_meetings("   ", None, 10)["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Semantic search refuses cloud judge and returns keyword fallback + settings message
    let cloud_sem = recall
        .semantic_search(
            "budget",
            Some(Arc::new(FixedJudge {
                local: false,
                score: 0.9,
            })),
            10,
        )
        .await
        .expect("cloud fallback");
    assert!(!cloud_sem.used_semantic);
    assert_eq!(
        cloud_sem.message.as_deref(),
        Some(SEMANTIC_SEARCH_LOCAL_MESSAGE)
    );
    assert!(!cloud_sem.hits.is_empty());

    // Semantic search succeeds with local judge
    let local_sem = recall
        .semantic_search(
            "budget",
            Some(Arc::new(FixedJudge {
                local: true,
                score: 0.9,
            })),
            10,
        )
        .await
        .expect("local semantic");
    assert!(local_sem.used_semantic);
    assert!(local_sem.message.unwrap().contains("on this computer"));
}

// ============================================================================
// 9. Diarization (`meeting.diarize.{clustering,fbank,embedder,assign}.py`)
// ============================================================================

#[test]
fn diarize_average_linkage_online_replay_fbank_and_dynamic_ort_parity() {
    // All 11 `_average_linkage` golden matrices (`meeting.diarize.clustering.py:156-181`)
    let inf = f64::INFINITY;
    assert_eq!(
        average_linkage(
            &[
                vec![0.0, 0.1, 0.9, 0.95],
                vec![0.1, 0.0, 0.92, 0.9],
                vec![0.9, 0.92, 0.0, 0.05],
                vec![0.95, 0.9, 0.05, 0.0],
            ],
            0.38
        ),
        vec![vec![0, 1], vec![2, 3]]
    );
    // Equal distances: merges into single group
    assert_eq!(
        average_linkage(
            &[
                vec![0.0, 0.2, 0.2, 0.2],
                vec![0.2, 0.0, 0.2, 0.2],
                vec![0.2, 0.2, 0.0, 0.2],
                vec![0.2, 0.2, 0.2, 0.0],
            ],
            0.38
        )
        .len(),
        1
    );
    // Tie between (0, 3) and (1, 2): row-major (0, 3) merges first
    assert_eq!(
        average_linkage(
            &[
                vec![0.0, 0.5, 0.6, 0.1],
                vec![0.5, 0.0, 0.1, 0.7],
                vec![0.6, 0.1, 0.0, 0.8],
                vec![0.1, 0.7, 0.8, 0.0],
            ],
            0.38
        ),
        vec![vec![0, 3], vec![1, 2]]
    );
    // Exact threshold 0.38 merges
    assert_eq!(
        average_linkage(
            &[
                vec![0.0, 0.38, 0.9],
                vec![0.38, 0.0, 0.9],
                vec![0.9, 0.9, 0.0]
            ],
            0.38
        ),
        vec![vec![0, 1], vec![2]]
    );
    // Chain: stops at 0.38, merges more at 0.7
    let chain = vec![
        vec![0.0, 0.3, 0.6, 0.9, 1.2],
        vec![0.3, 0.0, 0.3, 0.6, 0.9],
        vec![0.6, 0.3, 0.0, 0.3, 0.6],
        vec![0.9, 0.6, 0.3, 0.0, 0.3],
        vec![1.2, 0.9, 0.6, 0.3, 0.0],
    ];
    assert_eq!(
        average_linkage(&chain, 0.38),
        vec![vec![0, 1], vec![2, 3], vec![4]]
    );
    assert_eq!(
        average_linkage(&chain, 0.7),
        vec![vec![0, 1], vec![2, 3, 4]]
    );
    // Infinities never merge
    assert_eq!(
        average_linkage(
            &[
                vec![0.0, inf, 0.1],
                vec![inf, 0.0, inf],
                vec![0.1, inf, 0.0]
            ],
            0.38
        ),
        vec![vec![0, 2], vec![1]]
    );
    assert_eq!(average_linkage(&[vec![0.0]], 0.38), vec![vec![0]]);
    assert!(average_linkage(&[], 0.38).is_empty());
    assert_eq!(
        average_linkage(&[vec![0.0, 0.0], vec![0.0, 0.0]], 0.0),
        vec![vec![0, 1]]
    );

    // OnlineDiarizer pre-pin & 12-speaker MAX_CLUSTERS first-tie argmax (`meeting.diarize.clustering.py:70-81`)
    let embedder = Arc::new(FakeSpeakerEmbedder::new());
    let dummy_audio = vec![0.1f32; 16_000];
    let diarizer = OnlineDiarizer::new(Arc::clone(&embedder) as Arc<dyn SpeakerEmbedder>);
    diarizer.pin("sg_00", "p_human");
    let mut v0 = vec![0.0f32; 16];
    v0[0] = 1.0;
    embedder.push_embedding(v0);
    let a0 = diarizer
        .assign("sg_00", 0.0, 1.0, &dummy_audio, 16_000)
        .unwrap();
    assert_eq!(a0.participant_id, "p_human"); // pre-pin respected!

    // 12 orthogonal speakers: 1..10 create clusters, 11th & 12th tie at 0.0 -> join FIRST cluster (`spk_1`)
    let embedder2 = Arc::new(FakeSpeakerEmbedder::new());
    let diarizer2 = OnlineDiarizer::new(Arc::clone(&embedder2) as Arc<dyn SpeakerEmbedder>);
    let mut created_ids = Vec::new();
    for spk in 0..12 {
        let mut v = vec![0.0f32; 16];
        v[spk] = 1.0;
        embedder2.push_embedding(v);
        let a = diarizer2
            .assign(
                &format!("mx_{spk:02}"),
                spk as f64 * 1.5,
                spk as f64 * 1.5 + 1.0,
                &dummy_audio,
                16_000,
            )
            .unwrap();
        if spk < MAX_CLUSTERS {
            assert!(a.newly_created_participant);
            created_ids.push(a.participant_id);
        } else {
            assert!(!a.newly_created_participant);
            assert_eq!(a.participant_id, created_ids[0]); // first-tie argmax -> spk_1!
        }
    }
    assert_eq!(created_ids.len(), MAX_CLUSTERS);

    // fbank framing edges & post-CMN zero mean (`meeting.diarize.fbank.py`)
    let to_f32 =
        |v: Vec<i16>| -> Vec<f32> { v.into_iter().map(|s| f32::from(s) / 32_768.0).collect() };
    assert_eq!(compute_fbank_80(&to_f32(lcg_int16(100, 77))).len(), 0);
    assert_eq!(compute_fbank_80(&to_f32(lcg_int16(400, 77))).len(), 1);
    assert_eq!(compute_fbank_80(&to_f32(lcg_int16(559, 77))).len(), 1);
    assert_eq!(compute_fbank_80(&to_f32(lcg_int16(560, 77))).len(), 2);

    let noise_feats = compute_fbank_80(&to_f32(lcg_int16(4000, 31)));
    assert_eq!(noise_feats.len(), (4000 - 400) / 160 + 1);
    // Post-CMN mean per bin must be ~0.0 across all 80 Mel bins
    for bin in 0..80 {
        let mean: f32 = noise_feats.iter().map(|f| f[bin]).sum::<f32>() / noise_feats.len() as f32;
        assert!(mean.abs() < 1e-4, "CMN bin {bin} mean={mean}");
    }
    // Silence produces finite features
    let silence_feats = compute_fbank_80(&vec![0.0f32; 3200]);
    assert!(
        silence_feats
            .iter()
            .all(|f| f.iter().all(|v| v.is_finite()))
    );
    // Vector math sanity
    let unit = l2_normalize(&[3.0, 4.0]);
    assert!((cosine_similarity(&unit, &[0.6, 0.8]) - 1.0).abs() < 1e-6);
    assert!(
        OnnxWeSpeakerEmbedder::load(Path::new("/nonexistent.so"), Path::new("/nonexistent.onnx"))
            .is_err()
    );
}

// ============================================================================
// 10. ASR (`meeting.asr.{engine,offline}.py`)
// ============================================================================

#[test]
fn asr_digital_silence_ids_overlap_and_all_seven_mic_echo_cases_parity() {
    // `_is_digital_silence` (`meeting.asr.engine.py:112-122`)
    assert!(is_digital_silence_pcm16(&[]));
    assert!(is_digital_silence_pcm16(&[0]));
    assert!(is_digital_silence_pcm16(&[8, -8, 0]));
    assert!(!is_digital_silence_pcm16(&[9]));
    assert!(!is_digital_silence_pcm16(&[-9]));
    assert!(!is_digital_silence_pcm16(&[-32_768]));
    assert!(!is_digital_silence_pcm16(&[32_767]));

    // Deterministic IDs (`meeting.asr.engine.py:104-111`, `meeting.asr.offline.py:150-161`)
    let id1 = stable_segment_id("m_test", 1, 0);
    let id2 = stable_segment_id("m_test", 1, 1);
    assert!(id1.starts_with("sg_"));
    assert_eq!(id1, stable_segment_id("m_test", 1, 0));
    assert_ne!(id1, id2);
    assert_eq!(
        offline_segment_id("m1", "mic", 1.25, 0),
        offline_segment_id("m1", "mic", 1.25, 0)
    );
    assert!(offline_segment_id("m1", "mic", f64::NAN, 0).starts_with("sg_"));
    assert!(offline_segment_id("m1", "mic", f64::INFINITY, 0).starts_with("sg_"));

    // Hallucination filter
    assert!(is_hallucination(""));
    assert!(is_hallucination("Thank you for watching"));
    assert!(is_hallucination("the the the the"));
    assert!(!is_hallucination("Ship the parts on Monday."));

    // `drop_overlapped_prefix` (`meeting.asr.offline.py:120-126`)
    let kept = drop_overlapped_prefix(
        vec![
            seg("a", "mic", 9.0, 10.0, "ends at the edge"),
            seg("b", "mic", 9.0, 10.000001, "past"),
        ],
        10.0,
    );
    assert_eq!(
        kept.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["b"]
    );

    // ALL 7 `drop_mic_echo_rows` golden cases (`meeting.asr.offline.py:127-149`)
    let keep_ids = |rows: Vec<StoredSegment>| -> Vec<String> {
        remove_mic_echo(rows).into_iter().map(|s| s.id).collect()
    };
    // Case 1: vendor echo dropped, real & short backchannel "Monday." kept
    assert_eq!(
        keep_ids(vec![
            seg(
                "lb1",
                "loopback",
                10.0,
                14.0,
                "The vendor ships the parts on Monday."
            ),
            seg(
                "mic_echo",
                "mic",
                10.4,
                14.3,
                "vendor ships the parts on Monday"
            ),
            seg(
                "mic_real",
                "mic",
                15.0,
                17.0,
                "Great, I will tell the warehouse."
            ),
            seg("mic_short", "mic", 10.5, 11.0, "Monday."),
        ]),
        vec!["lb1", "mic_real", "mic_short"]
    );
    // Case 2: far apart in time -> kept
    assert_eq!(
        keep_ids(vec![
            seg("lb1", "loopback", 10.0, 12.0, "ship the parts on Monday"),
            seg("mic1", "mic", 40.0, 42.0, "ship the parts on Monday"),
        ]),
        vec!["lb1", "mic1"]
    );
    // Case 3: no loopback -> kept
    assert_eq!(
        keep_ids(vec![seg("mic1", "mic", 0.0, 1.0, "nothing to compare")]),
        vec!["mic1"]
    );
    // Case 4: exact 60% shared (3/5) dropped, 2/4 (50%) kept
    assert_eq!(
        keep_ids(vec![
            seg("lb", "loopback", 0.0, 3.0, "alpha beta gamma"),
            seg("m5", "mic", 0.5, 2.5, "alpha beta gamma delta epsilon"),
            seg("m4", "mic", 0.5, 2.5, "alpha beta delta epsilon"),
        ]),
        vec!["lb", "m4"]
    );
    // Case 5: exact 1.0s slack boundary (5.0 kept, 4.999 dropped)
    assert_eq!(
        keep_ids(vec![
            seg("lb", "loopback", 0.0, 4.0, "one two three"),
            seg("far", "mic", 5.0, 6.0, "one two three"),
            seg("near", "mic", 4.999, 6.0, "one two three"),
        ]),
        vec!["lb", "far"]
    );
    // Case 6: Unicode case-insensitive & punctuation ignored, non-mic channel untouched
    assert_eq!(
        keep_ids(vec![
            seg("lb", "loopback", 0.0, 2.0, "Ça va, très bien"),
            seg("m", "mic", 0.0, 2.0, "ça VA très très bien!"),
            seg("other", "other", 0.0, 2.0, "ça va très bien"),
        ]),
        vec!["lb", "other"]
    );
    // Case 7: repeated words count each occurrence (3 of 4 = 75% -> echo)
    assert_eq!(
        keep_ids(vec![
            seg("lb", "loopback", 0.0, 2.0, "yes yes"),
            seg("m", "mic", 0.0, 2.0, "yes yes yes no"),
        ]),
        vec!["lb"]
    );
}

#[test]
fn state_store_repair_and_undo_invalidate_serialized_card_cache_in_sqlite() {
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let store = MeetingStateStore::new(
        MeetingState::new("m_cache", "Cache Regression"),
        Some(Arc::clone(&repo)),
    );
    store
        .ensure_persisted(None, Some("parakeet-v3"))
        .expect("persist");
    store
        .append_segments(vec![seg("sg_valid", "mic", 0.0, 2.0, "Ship on Friday.")])
        .expect("append");

    // 1. Add item citing both a valid and a dangling segment ID (populates cached card JSON).
    let res = store.apply(
        ActorType::Agent,
        Some("agent"),
        &[json!({
            "op": "add_item",
            "id": "it_dec1",
            "card": "decisions",
            "text": "Ship on Friday",
            "evidence": ["sg_valid", "sg_dangling"]
        })],
    );
    assert!(res[0].ok);

    // 2. repair() strips `sg_dangling` without bumping item.revision; subsequent update_runtime()
    //    MUST NOT overwrite SQLite with stale pre-repair cached card JSON.
    assert!(store.repair() >= 1);
    store.update_runtime(|s| {
        s.finalization.detail = "Post-repair tick".to_owned();
    });
    let reopened =
        MeetingStateStore::open_from_db(Arc::clone(&repo), "m_cache").expect("reopen after repair");
    let item = reopened
        .snapshot()
        .find_item("it_dec1")
        .expect("item exists")
        .clone();
    assert_eq!(item.evidence, vec!["sg_valid"]);

    // 3. Edit item, undo the edit, then run update_runtime() and verify SQLite keeps undone text.
    let edit_res = store.apply(
        ActorType::Host,
        Some("host"),
        &[json!({
            "op": "update_item",
            "id": "it_dec1",
            "text": "Temporary edit"
        })],
    );
    assert!(edit_res[0].ok);
    let edit_seq = store.snapshot().seq;
    assert!(store.undo(edit_seq, Some("host")).ok);
    store.update_runtime(|s| {
        s.finalization.detail = "Post-undo tick".to_owned();
    });
    let reopened2 =
        MeetingStateStore::open_from_db(Arc::clone(&repo), "m_cache").expect("reopen after undo");
    let undone_item = reopened2
        .snapshot()
        .find_item("it_dec1")
        .expect("item exists after undo")
        .clone();
    assert_eq!(undone_item.text, "Ship on Friday");
}

// ============================================================================
// Additional 15 meeting.* golden-vector parity replays + loopback SSE perf
// ============================================================================

/// 1. `meeting.agent.base` — `merge_usage` accumulation & malformed input handling
#[test]
fn meeting_agent_base_merge_usage_parity() {
    let mut total = LlmUsage::default();
    assert!(LlmUsage::from_json(&json!(null)).is_none());
    assert!(LlmUsage::from_json(&json!({})).is_none());
    assert!(LlmUsage::from_json(&json!("not an object")).is_none());
    assert!(
        LlmUsage::from_json(&json!({"prompt_tokens": true, "completion_tokens": false})).is_none()
    );

    let u1 = LlmUsage::from_json(&json!({
        "prompt_tokens": 10,
        "completion_tokens": 5,
        "total_tokens": 15
    }))
    .expect("u1");
    total.merge(&u1);
    assert_eq!(total.prompt_tokens, 10);
    assert_eq!(total.completion_tokens, 5);
    assert_eq!(total.total_tokens, 15);
    assert_eq!(total.requests, 1);

    let u2 = LlmUsage::from_json(&json!({
        "prompt_tokens": 1,
        "completion_tokens": 2,
        "total_tokens": 3
    }))
    .expect("u2");
    total.merge(&u2);
    assert_eq!(total.prompt_tokens, 11);
    assert_eq!(total.completion_tokens, 7);
    assert_eq!(total.total_tokens, 18);
    assert_eq!(total.requests, 2);

    // Partial / provider-aliased payloads (`input_tokens`, `output_tokens`, `promptTokenCount`)
    let u3 = LlmUsage::from_json(&json!({ "input_tokens": 7 })).expect("u3");
    assert_eq!(u3.prompt_tokens, 7);
    assert_eq!(u3.total_tokens, 7);
    total.merge(&u3);
    assert_eq!(total.prompt_tokens, 18);
    assert_eq!(total.total_tokens, 25);
    assert_eq!(total.requests, 3);
}

/// 2. `meeting.capture.health` — capture RMS signal monitoring, pause/resume, and device health
#[test]
fn meeting_capture_health_rms_and_port_lifecycle_parity() {
    use ow_meeting::capture::{FakeMeetingAudioPort, MeetingAudioPort, compute_rms};

    assert_eq!(compute_rms(&[]), 0.0);
    assert_eq!(compute_rms(&vec![0.0f32; 4_000]), 0.0);

    let quiet = vec![50.0 / 32768.0; 4_000];
    let loud = vec![5000.0 / 32768.0; 4_000];
    assert!(compute_rms(&quiet) < 0.002);
    assert!((compute_rms(&loud) - (5000.0 / 32768.0)).abs() < 1e-5);

    let port = FakeMeetingAudioPort::new();
    let h0 = port.health();
    assert!(!h0.mic_active && !h0.loopback_active);

    // Pushing frames before start is ignored
    assert!(!port.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: loud.clone(),
        start_s: 0.0,
        end_s: 0.25,
    }));

    port.start().expect("start");
    let _rx = port.subscribe();
    assert!(port.health().mic_active);
    assert!(port.health().loopback_active);

    assert!(port.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: loud.clone(),
        start_s: 0.0,
        end_s: 0.25,
    }));
    assert!((port.health().mic_rms - compute_rms(&loud)).abs() < 1e-5);

    // Pause blocks frames cleanly without dropping device readiness; resume restores capture
    port.pause().expect("pause");
    assert!(!port.push_frame(AudioFrame {
        channel: AudioChannel::Others,
        samples_16k: loud.clone(),
        start_s: 0.25,
        end_s: 0.5,
    }));
    port.resume().expect("resume");
    assert!(port.push_frame(AudioFrame {
        channel: AudioChannel::Others,
        samples_16k: loud.clone(),
        start_s: 0.5,
        end_s: 0.75,
    }));
    assert!((port.health().loopback_rms - compute_rms(&loud)).abs() < 1e-5);

    port.stop().expect("stop");
    assert!(!port.health().mic_active && !port.health().loopback_active);
}

/// 3 & 10. `meeting.content` + `meeting.stored` — display titles, topics, corrupt state JSON,
/// and persisted DB round-trips
#[test]
fn meeting_content_and_stored_row_loading_parity() {
    use ow_meeting::state::public_meeting_summary;

    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));

    // Persist a full meeting with decisions, actions, and custom report
    let mut state = MeetingState::new("m_stored_1", "Planning Sync");
    state.topic = "Budget planning".to_owned();
    state.status = "ended".to_owned();
    state.cloud_enabled = true;
    state.finalization.status = "complete".to_owned();
    state.custom_reports.push(CustomReportRecord {
        id: "rp_ready".to_owned(),
        title: "Owners".to_owned(),
        request: "List owners".to_owned(),
        status: "ready".to_owned(),
        markdown: "Done".to_owned(),
        error: None,
        sources: Vec::new(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    let store = MeetingStateStore::new(state, Some(Arc::clone(&repo)));
    store
        .ensure_persisted(Some("/tmp/spool"), Some("parakeet-v3"))
        .expect("persist");
    store
        .append_segments(vec![seg("sg_1", "mic", 0.0, 2.0, "Ship Q3 budget.")])
        .expect("seg");
    let _ = store.apply(
        ActorType::Agent,
        Some("agent"),
        &[
            json!({"op":"add_item","card":"decisions","text":"Approve budget","evidence":["sg_1"]}),
            json!({"op":"add_item","card":"action_items","text":"Send budget sheet","evidence":["sg_1"]}),
        ],
    );

    let row = repo.get("m_stored_1").expect("get").expect("exists");
    let summary = public_meeting_summary(&row);
    assert_eq!(summary["id"], "m_stored_1");
    assert_eq!(summary["title"], "Planning Sync");
    assert_eq!(summary["topic"], "Budget planning");
    assert_eq!(summary["has_decisions"], true);
    assert_eq!(summary["has_actions"], true);
    assert_eq!(summary["finalization_status"], "complete");
    assert!(summary.get("host_token").is_none());
    assert!(summary.get("guest_token").is_none());

    // Reopen from DB preserves custom reports, cards, and segments
    let reopened =
        MeetingStateStore::open_from_db(Arc::clone(&repo), "m_stored_1").expect("reopen");
    assert_eq!(reopened.snapshot().topic, "Budget planning");
    assert_eq!(reopened.snapshot().custom_reports.len(), 1);
    assert_eq!(reopened.segments().len(), 1);

    // Corrupt / null / array state_json rows degrade gracefully without panicking (`meeting.stored.py`)
    for (id, bad_json) in [
        ("m_corrupt_1", Some("{broken".to_owned())),
        ("m_corrupt_2", None),
        ("m_corrupt_3", Some(String::new())),
        ("m_corrupt_4", Some("[1, 2]".to_owned())),
    ] {
        repo.create(NewMeeting {
            id: Some(id.to_owned()),
            title: "Fallback Title".to_owned(),
            status: Some("ended".to_owned()),
            started_at: Some(chrono::Utc::now()),
            notes: String::new(),
            summary: String::new(),
            asr_model: None,
            agent_provider: None,
            agent_model: None,
            spool_dir: None,
            state_json: bad_json,
            tags: Vec::new(),
            metadata_json: None,
        })
        .expect("create corrupt row");
        let r = repo.get(id).expect("get").expect("row");
        let pub_sum = public_meeting_summary(&r);
        assert_eq!(pub_sum["title"], "Fallback Title");
        assert_eq!(pub_sum["finalization_status"], "idle");
        let loaded = MeetingStateStore::open_from_db(Arc::clone(&repo), id).expect("graceful open");
        assert_eq!(loaded.snapshot().meeting_id, id);
        assert_eq!(loaded.snapshot().title, "Fallback Title");
    }
}

/// 4. `meeting.dev_fixture` — seeding a deterministic multi-turn demo meeting into state store
#[test]
fn meeting_dev_fixture_demo_seeding_parity() {
    let store = MeetingStateStore::new(MeetingState::new("m_demo", "Quarterly sync"), None);
    let me = store.apply(
        ActorType::System,
        Some("dev_fixture"),
        &[
            json!({"op":"upsert_participant","id":"p_me","display_name":"Me","kind":"me","is_provisional":false}),
            json!({"op":"upsert_participant","id":"p_alex","display_name":"Alex","kind":"others_cluster","is_provisional":false}),
        ],
    );
    assert!(me.iter().all(|r| r.ok));

    let seeded = store
        .append_segments(vec![
            StoredSegment {
                id: "sg_000000000001".to_owned(),
                seq: 1,
                start_s: 0.0,
                end_s: 4.5,
                text: "Let's review the Q3 release timeline.".to_owned(),
                channel: "mic".to_owned(),
                speaker_participant_id: Some("p_me".to_owned()),
                speaker_label: Some("Me".to_owned()),
                speaker_pinned: false,
                speaker_source: "channel".to_owned(),
            },
            StoredSegment {
                id: "sg_000000000002".to_owned(),
                seq: 2,
                start_s: 5.0,
                end_s: 9.2,
                text: "Alex will publish the beta notes on Friday.".to_owned(),
                channel: "loopback".to_owned(),
                speaker_participant_id: Some("p_alex".to_owned()),
                speaker_label: Some("Alex".to_owned()),
                speaker_pinned: false,
                speaker_source: "diarizer".to_owned(),
            },
        ])
        .expect("seed segments");
    assert_eq!(seeded.len(), 2);
    let note = store.apply(
        ActorType::Host,
        Some("p_me"),
        &[json!({"op":"add_item","card":"user_notes","text":"Confirm beta rollout checklist"})],
    );
    assert!(note[0].ok);
    assert_eq!(store.repair(), 0);
    assert_eq!(store.snapshot().participants.len(), 2);
    assert_eq!(store.snapshot().cards["user_notes"].len(), 1);
}

/// `meeting.diarize.assign` — exact sample slicing (`round_ties_even`), clamping, origin_s, resampling, and embedder failure degradation
#[test]
fn meeting_diarize_assign_slicing_origin_resampling_and_errors_parity() {
    use ow_meeting::diarize::{assign_segment_speakers, slice_audio_for_segment};

    let frames_16k: Vec<f32> = lcg_int16(16_000, 5)
        .into_iter()
        .map(|s| f32::from(s) / 32768.0)
        .collect();

    // Case 1: 16 kHz exact slicing
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.0, 0.25).len(),
        4_000
    );
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.25, 0.5).len(),
        4_000
    );
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.7500312, 1.0).len(),
        4_000
    );

    // Case 2: clamping (early, late, outside, reversed, empty)
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 0.0, -1.0, 0.1).len(),
        1_600
    );
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.9, 5.0).len(),
        1_600
    );
    assert!(slice_audio_for_segment(&frames_16k, 16_000, 0.0, 2.0, 3.0).is_empty());
    assert!(slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.6, 0.4).is_empty());
    assert!(slice_audio_for_segment(&frames_16k, 16_000, 0.0, 0.3, 0.3).is_empty());

    // Case 3: non-zero meeting-time origin (origin_s = 120.0)
    assert_eq!(
        slice_audio_for_segment(&frames_16k, 16_000, 120.0, 120.0, 120.5).len(),
        8_000
    );
    assert!(slice_audio_for_segment(&frames_16k, 16_000, 120.0, 119.0, 119.9).is_empty());

    // Case 4 & 5: 48 kHz and 44.1 kHz slices resampled cleanly to 16 kHz
    let frames_48k: Vec<f32> = lcg_int16(14_400, 8)
        .into_iter()
        .map(|s| f32::from(s) / 32768.0)
        .collect();
    let r1 = slice_audio_for_segment(&frames_48k, 48_000, 0.0, 0.0, 0.1);
    assert_eq!(r1.len(), 4_800);
    assert_eq!(resample_to_16k(r1, 48_000).len(), 1_600);

    let frames_44k: Vec<f32> = lcg_int16(17_640, 9)
        .into_iter()
        .map(|s| f32::from(s) / 32768.0)
        .collect();
    let s1 = slice_audio_for_segment(&frames_44k, 44_100, 0.0, 0.0, 0.2);
    assert_eq!(s1.len(), 8_820);
    assert_eq!(resample_to_16k(s1, 44_100).len(), 3_200);

    // Case 6: half-sample positions at 8 kHz (0.5 -> 0, 1.5 -> 2, 2.5 -> 2 via round-to-even!)
    let frames_8k: Vec<f32> = lcg_int16(64, 10)
        .into_iter()
        .map(|s| f32::from(s) / 32768.0)
        .collect();
    let h1 = slice_audio_for_segment(&frames_8k, 8_000, 0.0, 0.0000625, 0.0001875);
    assert_eq!(h1.len(), 2, "0.5 rounds to 0, 1.5 rounds to 2");
    let h2 = slice_audio_for_segment(&frames_8k, 8_000, 0.0, 0.0001875, 0.0003125);
    assert_eq!(h2.len(), 0, "1.5 rounds to 2, 2.5 rounds to 2");

    // Embedder failure latches degraded cleanly without crashing assignment
    let fake_emb = Arc::new(FakeSpeakerEmbedder::new());
    fake_emb.fail_next_call();
    let diarizer = OnlineDiarizer::new(fake_emb);
    let store = MeetingStateStore::new(MeetingState::new("m_assign", "Assign"), None);
    let mut segs = vec![seg("boom", "loopback", 0.0, 1.0, "hello")];
    let mut map = std::collections::HashMap::new();
    map.insert("boom".to_owned(), frames_16k);
    assign_segment_speakers(&diarizer, &store, &mut segs, &map, TARGET_SAMPLE_RATE);
    assert!(!diarizer.is_available());
    assert!(segs[0].speaker_participant_id.is_none());
}

/// 6. `meeting.export.json_export` — Unicode preservation, escaping, and zero secret token leakage
#[test]
fn meeting_export_json_export_parity() {
    use ow_meeting::export::export_json;

    let mut state = MeetingState::new("m_export", "Planning Sync — Q3");
    state.status = "ended".to_owned();
    state.started_at = "2026-03-15T14:30:00Z".to_owned();
    state.ended_at = Some("2026-03-15T15:00:00Z".to_owned());
    state.rolling_summary = "Line one\nLine \"two\"\t".to_owned();
    state.cards.get_mut("key_points").unwrap().push(CardItem {
        id: "it_1".to_owned(),
        card: "key_points".to_owned(),
        text: "Ship béta 😀".to_owned(),
        evidence: vec!["sg_1".to_owned()],
        data: json!({"n": 1.0, "big": 1_000_000_000_000_000i64, "neg": -0.5, "e": 1e-7}),
        status: "proposed".to_owned(),
        pinned: false,
        confirmed: false,
        revision: 1,
        author_type: "agent".to_owned(),
        author_id: Some("agent".to_owned()),
        created_at: "2026-03-15T14:30:00Z".to_owned(),
        updated_at: "2026-03-15T14:30:00Z".to_owned(),
    });
    let segments = vec![
        seg("sg_1", "mic", 5.0, 8.0, "Welcome — everyone"),
        seg("sg_2", "loopback", 10.0, 14.25, ""),
    ];

    let raw = export_json(&state, &segments).expect("export json");
    let parsed: Value = serde_json::from_str(&raw).expect("valid json");
    assert_eq!(parsed["meeting_id"], "m_export");
    assert_eq!(parsed["title"], "Planning Sync — Q3");
    assert_eq!(
        parsed["state"]["cards"]["key_points"][0]["text"],
        "Ship béta 😀"
    );
    assert_eq!(
        parsed["state"]["rolling_summary"],
        "Line one\nLine \"two\"\t"
    );
    assert_eq!(parsed["segments"][0]["text"], "Welcome — everyone");
    assert!(!raw.contains("host_token"));
    assert!(!raw.contains("guest_token"));

    // Empty state + empty segments exports valid JSON
    let empty_raw = export_json(&MeetingState::new("", ""), &[]).expect("empty export");
    let empty_val: Value = serde_json::from_str(&empty_raw).expect("valid empty json");
    assert_eq!(empty_val["segments"], json!([]));
}

/// 7. `meeting.platform` — speaker backend safety policy & cross-platform support contracts
#[test]
fn meeting_platform_and_speaker_backend_policy_parity() {
    // Saved OpenAI speaker backend ALWAYS resolves to local (`a10-openai-speakers-read-local`)
    let mut settings = AppSettings::default();
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::OpenAi;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::Off;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );
    settings.meetings.meeting_speaker_id_backend = MeetingSpeakerIdBackend::Local;
    assert_eq!(
        resolve_meeting_speaker_backend(&settings),
        MeetingSpeakerIdBackend::Local
    );

    // Surround loopback fallback policy (`a25-stereo-fallback-for-surround-only`)
    assert!(!should_try_stereo_loopback_fallback(1));
    assert!(!should_try_stereo_loopback_fallback(2));
    assert!(should_try_stereo_loopback_fallback(4));
    assert!(should_try_stereo_loopback_fallback(6));
    assert!(should_try_stereo_loopback_fallback(8));
}

/// `meeting.recovery` — crash spool scan, PCM tail salvage, orphan WAV reconciliation, deleted markers, and local-only remote recovery (`a25-remote-meeting-consent`)
#[test]
fn meeting_recovery_pcm_tails_orphans_and_remote_local_only_parity() {
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
    use ow_engine::{CancellationToken, Transcript};
    use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
    use ow_meeting::recovery::{
        finalize_recovered_meeting, reconcile_orphan_wavs, salvage_pcm_tails,
        scan_interrupted_meetings,
    };

    let tmp = tempfile::tempdir().expect("tempdir");

    // Case A: Active interrupted meeting with raw PCM tail & remote_asr_used=true
    let spool = MeetingSpool::open(tmp.path(), "m_rec_1", "Remote Crash", true).expect("spool");
    spool
        .write_chunk(&AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: saw_signal_i16(16_000, 6_000, 641)
                .into_iter()
                .map(|s| f32::from(s) / 32768.0)
                .collect(),
            start_s: 0.0,
            end_s: 1.0,
        })
        .expect("chunk");
    drop(spool); // Simulate crash without finalize()

    // Case B: Deleted spool folder must be skipped by scan
    let del_dir = tmp.path().join("m_deleted");
    std::fs::create_dir_all(&del_dir).unwrap();
    std::fs::write(del_dir.join(".deleted"), b"").unwrap();
    std::fs::write(del_dir.join("session_mic.pcm"), vec![1u8; 64]).unwrap();

    // Case C: Orphan spool folder with no manifest.json but orphan chunk WAV
    let orphan_dir = tmp.path().join("m_orphan");
    std::fs::create_dir_all(orphan_dir.join("chunks")).unwrap();
    ow_meeting::capture::write_wav_pcm16(
        &orphan_dir.join("chunks").join("loopback_0001.wav"),
        &vec![0.1f32; 8_000],
        TARGET_SAMPLE_RATE,
    )
    .unwrap();
    let orphans = reconcile_orphan_wavs(&orphan_dir);
    assert_eq!(orphans.len(), 1);
    assert_eq!(orphans[0].0, AudioChannel::Others);

    let found = scan_interrupted_meetings(tmp.path()).expect("scan");
    assert_eq!(found.len(), 2);
    let rec1 = found
        .iter()
        .find(|m| m.meeting_id == "m_rec_1")
        .expect("rec1");
    assert!(rec1.remote_asr_used);
    assert!(rec1.has_mic_audio);

    // Salvage PCM tails creates playable WAV
    let (mic_wav, lb_wav) =
        salvage_pcm_tails(&rec1.spool_dir, TARGET_SAMPLE_RATE).expect("salvage");
    assert!(mic_wav.is_some());
    assert!(lb_wav.is_none());

    // Finalize locally — keeps remote audio strictly on this computer (`a25-remote-meeting-consent`)
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    speech.push_response(Ok(Transcript {
        text: "Recovered locally.".to_owned(),
        words: Vec::new(),
        audio_processed_s: 1.0,
        segments: Vec::new(),
    }));
    let asr = MeetingAsrWorker::new(
        speech as Arc<dyn SpeechBackend>,
        MeetingAsrConfig::default(),
    );
    let outcome =
        finalize_recovered_meeting(rec1, Arc::clone(&repo), &asr, &CancellationToken::none())
            .expect("recover");
    assert!(outcome.kept_local_only);
    assert!(outcome.recovered_segments >= 1);

    let loaded = MeetingStateStore::open_from_db(repo, "m_rec_1").expect("reopen");
    assert_eq!(loaded.snapshot().status, "ended");
    assert_eq!(
        loaded.snapshot().finalization.detail,
        "Recovered locally on this computer."
    );

    // Re-scanning no longer reports m_rec_1 as interrupted
    let remaining = scan_interrupted_meetings(tmp.path()).expect("rescan");
    assert!(!remaining.iter().any(|m| m.meeting_id == "m_rec_1"));
}

/// 9. `meeting.state.review` — citation checks, invalidation, and local-only InsightReviewer
#[tokio::test]
async fn meeting_state_review_and_citation_invalidation_parity() {
    use ow_ai::judge::REVIEW_NEEDS_LOCAL_JUDGE;
    use ow_core::InsightReviewSensitivity;
    use ow_meeting::intel::citations::CitationVerifier;
    use ow_meeting::intel::review::InsightReviewer;

    let store = MeetingStateStore::new(MeetingState::new("m_rev", "Review Test"), None);
    store
        .append_segments(vec![seg("sg_1", "mic", 0.0, 2.0, "Send the paper links.")])
        .unwrap();
    let added = store.apply(
        ActorType::Agent,
        Some("agent"),
        &[json!({
            "op": "add_item",
            "id": "it_a",
            "card": "action_items",
            "text": "Send the paper links",
            "evidence": ["sg_1"]
        })],
    );
    assert!(added[0].ok);

    // Hosted judge refused cleanly with `REVIEW_NEEDS_LOCAL_JUDGE` (`a29-local-meeting-judgments`)
    let hosted_judge: Arc<dyn FastJudge> = Arc::new(FixedJudge {
        local: false,
        score: 0.9,
    });
    let hosted_reviewer = InsightReviewer::new(
        Some(Arc::clone(&hosted_judge)),
        InsightReviewSensitivity::Normal,
        4.0,
    );
    assert_eq!(hosted_reviewer.per_question_timeout_s(), 12.0);
    let hosted_out = hosted_reviewer.run(&store).await;
    assert_eq!(hosted_out.status, "unavailable");
    assert_eq!(hosted_out.message, REVIEW_NEEDS_LOCAL_JUDGE);

    // Local judge runs review and citation verification
    let local_judge: Arc<dyn FastJudge> = Arc::new(FixedJudge {
        local: true,
        score: 0.30,
    });
    let local_reviewer = InsightReviewer::new(
        Some(Arc::clone(&local_judge)),
        InsightReviewSensitivity::Thorough,
        15.0,
    );
    assert_eq!(local_reviewer.per_question_timeout_s(), 15.0);
    let local_out = local_reviewer.run(&store).await;
    assert_eq!(local_out.status, "done");

    let verifier = CitationVerifier::new(Some(Arc::new(FixedJudge {
        local: true,
        score: 0.88,
    })));
    assert_eq!(verifier.verify_store(&store).await.expect("verify"), 1);
    let item_id = store.snapshot().cards["action_items"][0].id.clone();
    assert!(store.snapshot().citation_checks[&item_id].supported);
    assert!(!store.snapshot().citation_checks[&item_id].invalidated);

    // Invalidation marks existing citation checks invalidated so next verify re-checks them
    CitationVerifier::invalidate_all(&store);
    assert!(store.snapshot().citation_checks[&item_id].invalidated);
}

/// 11. `meeting.voice_help` — wake name resolution, dedupe, OpenWhisper display collapse, and regex matching
#[test]
fn meeting_voice_help_guide_and_wake_patterns_parity() {
    use ow_meeting::intel::voice::{compile_wake_pattern, mentions_assistant, voice_command_guide};

    // Empty / blank -> default OpenWhisper wake names with "OpenWhisper" collapsed once
    let default_guide = voice_command_guide(&[]);
    assert_eq!(default_guide["primary"], "Assistant");
    assert_eq!(
        default_guide["names"],
        json!(["Assistant", "Note taker", "OpenWhisper"])
    );
    let custom = voice_command_guide(&["cleo".into()]);
    assert_eq!(custom["primary"], "Cleo");
    assert!(
        custom["examples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["phrase"].as_str().unwrap().starts_with("Cleo, "))
    );
    let default_names: Vec<&str> = default_guide["wake_names"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(default_names.contains(&"OpenWhisper"));
    assert_eq!(
        default_names
            .iter()
            .filter(|&&n| n == "OpenWhisper")
            .count(),
        1
    );

    // Explicit cases from `meeting.voice_help.py`
    let ow_dedupe =
        voice_command_guide(&["  Open   Whisper  ".to_owned(), "OPENWHISPER".to_owned()]);
    assert!(
        ow_dedupe["wake_names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "OpenWhisper")
    );

    let deduped = voice_command_guide(&[
        "scribe".to_owned(),
        "assistant".to_owned(),
        "Assistant".to_owned(),
        "helper".to_owned(),
    ]);
    assert_eq!(
        deduped["wake_names"],
        json!(["scribe", "assistant", "helper"])
    );

    let unicode = voice_command_guide(&["écho".to_owned(), "ÉCHO".to_owned()]);
    assert!(!unicode["wake_names"].as_array().unwrap().is_empty());

    // Whole-word case-insensitive hyphen/space/concat matching
    let pat = compile_wake_pattern(&["open whisper".to_owned(), "note taker".to_owned()]);
    assert!(mentions_assistant("OpenWhisper, mark that", pat.as_ref()));
    assert!(mentions_assistant(
        "Hey open-whisper please note",
        pat.as_ref()
    ));
    assert!(mentions_assistant("Note taker add action", pat.as_ref()));
    assert!(!mentions_assistant("openwhispered something", pat.as_ref()));
    assert!(!mentions_assistant("   ", pat.as_ref()));
    assert!(compile_wake_pattern(&["   ".to_owned()]).is_none());
}

/// 12 & 13. `meeting.web.api` + `meeting.web.auth` — all 21 auth vectors, strict query parsers,
/// and malformed cursor rejection
#[tokio::test]
async fn meeting_web_auth_and_api_cursor_parity() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
    use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
    use ow_meeting::capture::FakeMeetingAudioPort;
    use ow_meeting::consent::ScriptedConsentGate;
    use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
    use ow_meeting::web::auth::{constant_time_eq, percent_decode};
    use ow_meeting::web::{
        AuthRole, DashboardState, TokenPair, WsHub, build_router, parse_query_last,
        parse_strict_bool, parse_strict_i64,
    };
    use tower::ServiceExt;

    // All `meeting.web.auth.py` resolve_role vectors
    let host = "host-token-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let guest = "guest-token-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let pair = TokenPair {
        host: host.to_owned(),
        guest: guest.to_owned(),
    };
    assert_eq!(pair.authenticate(host), Some(AuthRole::Host));
    assert_eq!(pair.authenticate(guest), Some(AuthRole::Guest));
    assert_eq!(pair.authenticate("nope"), None);
    assert_eq!(pair.authenticate(""), None);
    assert_eq!(pair.authenticate(&host[..host.len() - 1]), None);
    assert_eq!(pair.authenticate(&format!("{host}x")), None);
    assert_eq!(pair.authenticate(&host.to_uppercase()), None);
    assert_eq!(pair.authenticate(&format!(" {host}")), None);

    // Same token for host & guest -> host wins
    let same = TokenPair {
        host: "same".to_owned(),
        guest: "same".to_owned(),
    };
    assert_eq!(same.authenticate("same"), Some(AuthRole::Host));

    // Empty host or guest never authenticates empty input
    let empty_pair = TokenPair {
        host: String::new(),
        guest: String::new(),
    };
    assert_eq!(empty_pair.authenticate(""), None);

    // UTF-8 token matching
    let utf8_pair = TokenPair {
        host: "été".to_owned(),
        guest: guest.to_owned(),
    };
    assert_eq!(utf8_pair.authenticate("été"), Some(AuthRole::Host));
    assert!(constant_time_eq("été".as_bytes(), "été".as_bytes()));
    assert!(!constant_time_eq(b"abc", b"abd"));

    // Query parsing & strict integer/bool validation (`meeting.web.api.py`)
    assert_eq!(
        parse_query_last(Some("a=1&token=old&token=new"), "token").as_deref(),
        Some("new")
    );
    assert_eq!(percent_decode("hello+world%21"), "hello world!");
    assert_eq!(parse_strict_i64(" 42 "), Ok(42));
    assert!(parse_strict_i64("1_0").is_err());
    assert!(parse_strict_i64("2.0").is_err());
    assert!(parse_strict_i64("").is_err());
    assert_eq!(parse_strict_bool("true"), Ok(true));
    assert_eq!(parse_strict_bool("0"), Ok(false));
    assert!(parse_strict_bool("maybe").is_err());

    // Malformed transcript & history cursors from `meeting.web.api.py` return 400
    let tmp = tempdir().expect("tempdir");
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    let asr = Arc::new(MeetingAsrWorker::new(
        speech as Arc<dyn SpeechBackend>,
        MeetingAsrConfig::default(),
    ));
    let consent = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![]));
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: Arc::clone(&repo),
        audio_port: Arc::new(FakeMeetingAudioPort::new()),
        asr_worker: asr,
        diarizer: None,
        consent_gate: consent.clone(),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let started = engine
        .start(MeetingStartOptions {
            title: "Cursor Parity".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            ..Default::default()
        })
        .await
        .expect("start");
    let hub = Arc::new(WsHub::new(Arc::clone(&engine), "http://127.0.0.1"));
    let dash = Arc::new(DashboardState {
        engine: Arc::clone(&engine),
        repo: Arc::clone(&repo),
        hub,
        refinalize: Arc::new(RefinalizeCoordinator::new()),
        consent_gate: consent,
        spool_root: tmp.path().to_path_buf(),
        dist_dir: None,
        base_url: std::sync::Mutex::new("http://127.0.0.1".to_owned()),
        settings: AppSettings::default(),
        insights_destination: None,
        fast_judge: None,
        report_runner: None,
        rerun_core_factory: None,
        read_sources: None,
        controls: None,
        fallback_tokens: None,
    });
    let app = build_router(dash);

    let nested = "W".repeat(1025);
    for bad_cursor in ["bad", "!!!", "e30", "WzEsMiwzXQ", "MQ", "bnVsbA", &nested] {
        let resp = app
            .clone()
            .oneshot(
                Request::get(format!(
                    "/api/transcript?token={}&cursor={bad_cursor}",
                    started.host_token
                ))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "malformed cursor {bad_cursor} must return 400"
        );
    }
}

/// `meeting.web.ws` — WS hello, ping/pong, oversized/binary/bad-JSON errors, guest undo refusal, and seq validation
#[tokio::test]
async fn meeting_web_ws_protocol_and_validation_parity() {
    use futures_util::{SinkExt, StreamExt};
    use ow_engine::backend::{FakeSpeechBackend, ModelLoadConfig, SpeechBackend};
    use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
    use ow_meeting::capture::FakeMeetingAudioPort;
    use ow_meeting::consent::ScriptedConsentGate;
    use ow_meeting::engine::{MeetingEngine, MeetingEngineDeps, MeetingStartOptions};
    use ow_meeting::web::ws::MAX_WS_MESSAGE_CHARS;
    use ow_meeting::web::{DashboardServer, DashboardServerConfig, DashboardState, WsHub};
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    let tmp = tempdir().expect("tempdir");
    let db = Database::in_memory().expect("db");
    let repo = Arc::new(MeetingsRepository::new(db));
    let speech = Arc::new(FakeSpeechBackend::new());
    speech.load_model(ModelLoadConfig::default()).expect("load");
    let asr = Arc::new(MeetingAsrWorker::new(
        speech as Arc<dyn SpeechBackend>,
        MeetingAsrConfig::default(),
    ));
    let consent = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![]));
    let engine = Arc::new(MeetingEngine::new(MeetingEngineDeps {
        repo: Arc::clone(&repo),
        audio_port: Arc::new(FakeMeetingAudioPort::new()),
        asr_worker: asr,
        diarizer: None,
        consent_gate: consent.clone(),
        core_factory: None,
        read_sources: None,
        fast_judge: None,
    }));
    let started = engine
        .start(MeetingStartOptions {
            title: "WS Parity".to_owned(),
            spool_root: tmp.path().to_path_buf(),
            ..Default::default()
        })
        .await
        .expect("start");
    let hub = Arc::new(WsHub::new(Arc::clone(&engine), "http://127.0.0.1"));
    let dash = Arc::new(DashboardState {
        engine: Arc::clone(&engine),
        repo: Arc::clone(&repo),
        hub,
        refinalize: Arc::new(RefinalizeCoordinator::new()),
        consent_gate: consent,
        spool_root: tmp.path().to_path_buf(),
        dist_dir: None,
        base_url: std::sync::Mutex::new("http://127.0.0.1".to_owned()),
        settings: AppSettings::default(),
        insights_destination: None,
        fast_judge: None,
        report_runner: None,
        rerun_core_factory: None,
        read_sources: None,
        controls: None,
        fallback_tokens: None,
    });
    let server = DashboardServer::start(DashboardServerConfig::default(), dash)
        .await
        .expect("start ws server");
    let addr = server.local_addr();

    let (mut host_ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token={}", started.host_token))
            .await
            .expect("connect host");
    let hello: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["role"], "host");

    // ping -> pong
    host_ws
        .send(WsMsg::Text(r#"{"type":"ping"}"#.into()))
        .await
        .unwrap();
    let pong: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(pong["type"], "pong");

    // Binary frame -> error
    host_ws
        .send(WsMsg::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    let bin_err: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(bin_err["error"], "binary_frames_not_supported");

    // Oversized frame (> MAX_WS_MESSAGE_CHARS) -> message_too_large
    let huge = "a".repeat(MAX_WS_MESSAGE_CHARS + 1);
    host_ws.send(WsMsg::Text(huge.into())).await.unwrap();
    let size_err: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(size_err["error"], "message_too_large");

    // Malformed JSON & invalid undo seq
    host_ws.send(WsMsg::Text("{bad".into())).await.unwrap();
    let bad_json: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(bad_json["error"], "invalid_json");

    host_ws
        .send(WsMsg::Text(
            r#"{"type":"undo","client_action_id":"u1","seq":"not_an_int"}"#.into(),
        ))
        .await
        .unwrap();
    let bad_seq: Value =
        serde_json::from_str(&host_ws.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
    assert_eq!(bad_seq["ok"], false);
    assert_eq!(bad_seq["error"], "invalid_seq");

    // Guest cannot undo
    let (mut guest_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws?token={}&name=Sam&guest_id=g_stable1",
        started.guest_token
    ))
    .await
    .expect("connect guest");
    let _g_hello = guest_ws.next().await.unwrap().unwrap();
    guest_ws
        .send(WsMsg::Text(
            r#"{"type":"undo","client_action_id":"gu1","seq":1}"#.into(),
        ))
        .await
        .unwrap();
    let mut saw_host_req = false;
    for _ in 0..5 {
        let v: Value =
            serde_json::from_str(&guest_ws.next().await.unwrap().unwrap().into_text().unwrap())
                .unwrap();
        if v["type"] == "action_result" && v["client_action_id"] == "gu1" {
            assert_eq!(v["ok"], false);
            assert_eq!(v["error"], "host_required");
            saw_host_req = true;
            break;
        }
    }
    assert!(saw_host_req);
    server.stop().await;
}

/// 15. `meeting.agent.typesafe_signals` — complete topic shift + voice command classification parity
#[tokio::test]
async fn meeting_agent_typesafe_signals_complete_parity() {
    use ow_ai::judge::VOICE_NEEDS_LOCAL_JUDGE;
    use ow_meeting::intel::voice::VoiceCommandListener;

    struct ScriptedChoiceJudge {
        local: bool,
        reply: Option<Value>,
    }

    #[async_trait]
    impl FastJudge for ScriptedChoiceJudge {
        async fn judge(
            &self,
            _state: &Value,
            _questions: &Value,
            _timeout_s: Option<f64>,
            _cancel: &CancelToken,
        ) -> Option<Value> {
            self.reply.clone()
        }

        fn model(&self) -> String {
            "scripted-signal-judge".to_owned()
        }

        fn is_local(&self) -> bool {
            self.local
        }
    }

    // Topic shift detection: threshold 0.50, empty segments false, cloud judge strictly ignored
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_sig", "Signals"),
        None,
    ));
    let core: Arc<dyn MeetingAgentCore> = Arc::new(StubCore {
        online: true,
        fail_with: std::sync::Mutex::new(Vec::new()),
    });
    let sched_high = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::clone(&core),
        Arc::new(DisabledReadSources),
        Some(Arc::new(FixedJudge {
            local: true,
            score: 0.91,
        })),
        SchedulerConfig::default(),
    );
    let long_seg = seg("sg_long", "mic", 0.0, 5.0, &"é".repeat(6_001));
    assert!(!sched_high.detect_topic_shift(&[], "budget").await);
    assert!(sched_high.detect_topic_shift(&[long_seg], "budget").await);

    let sched_low = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::clone(&core),
        Arc::new(DisabledReadSources),
        Some(Arc::new(FixedJudge {
            local: true,
            score: 0.49,
        })),
        SchedulerConfig::default(),
    );
    assert!(
        !sched_low
            .detect_topic_shift(&[seg("sg_a", "mic", 0.0, 2.0, "hiring plans")], "budget")
            .await
    );

    let sched_cloud = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::clone(&core),
        Arc::new(DisabledReadSources),
        Some(Arc::new(FixedJudge {
            local: false,
            score: 0.99,
        })),
        SchedulerConfig::default(),
    );
    assert!(
        !sched_cloud
            .detect_topic_shift(&[seg("sg_b", "mic", 0.0, 2.0, "hiring plans")], "budget")
            .await,
        "cloud judge must never be queried for meeting topic shifts"
    );

    // Voice command choices across all cases from `meeting.agent.typesafe_signals.py`
    store
        .append_segments(vec![seg("sg_prev", "mic", 1.0, 3.0, "We ship Friday.")])
        .unwrap();

    // Cloud judge refused with exact `VOICE_NEEDS_LOCAL_JUDGE`
    let vl_cloud = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::new(ScriptedChoiceJudge {
            local: false,
            reply: Some(json!({"q": {"choice": "mark_decision", "confidence": 0.93}})),
        })),
        None,
    );
    let cloud_out = vl_cloud
        .observe(&seg(
            "sg_c1",
            "mic",
            4.0,
            6.0,
            "Assistant, mark that as a decision.",
        ))
        .await;
    assert!(cloud_out.triggered);
    assert_eq!(cloud_out.applied_ops, 0);
    assert_eq!(
        cloud_out.feedback.as_ref().unwrap().message,
        VOICE_NEEDS_LOCAL_JUDGE
    );

    // Local mark_decision with a reliable classification.
    let vl_dec = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::new(ScriptedChoiceJudge {
            local: true,
            reply: Some(json!({"q": {"choice": "mark_decision", "confidence": 0.93}})),
        })),
        Some(vec!["assistant".to_owned()]),
    );
    let dec_out = vl_dec
        .observe(&seg(
            "sg_c2",
            "mic",
            4.0,
            6.0,
            "Assistant, mark that as a decision.",
        ))
        .await;
    assert!(dec_out.triggered);
    assert_eq!(dec_out.command, "mark_decision");
    assert_eq!(dec_out.applied_ops, 1);

    // Local fix_transcript requires evidence of the misheard term.
    let vl_fix = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::new(ScriptedChoiceJudge {
            local: true,
            reply: Some(json!({"q": {"choice": "fix_transcript", "confidence": 0.71}})),
        })),
        Some(vec!["note taker".to_owned()]),
    );
    let fix_out = vl_fix
        .observe(&seg(
            "sg_c3",
            "mic",
            7.0,
            9.0,
            "  note taker, replace Acme with Acme Labs  ",
        ))
        .await;
    assert_eq!(fix_out.command, "fix_transcript");
    assert_eq!(fix_out.applied_ops, 0);
    assert_eq!(fix_out.feedback.unwrap().phase, "uncertain");
    store
        .append_segments(vec![seg("sg_term", "mic", 6., 7., "Acme will ship.")])
        .unwrap();
    let fix = vl_fix
        .observe(&seg(
            "sg_fix",
            "mic",
            7.,
            9.,
            "Note taker, I said Acme Labs, not Acme please.",
        ))
        .await;
    assert_eq!(fix.applied_ops, 1);
    let spoken = store.snapshot().cards["user_notes"][0].clone();
    assert_eq!(spoken.data["kind"], "term_correction");
    assert_eq!(spoken.evidence, ["sg_term", "sg_fix"]);
    assert_eq!(
        store.get_segment("sg_term").unwrap().text,
        "Acme Labs will ship."
    );
    assert!(
        store.apply(
            ActorType::Host,
            None,
            &[json!({"op":"remove_item","id":spoken.id})]
        )[0]
        .ok
    );
    assert_eq!(
        store.get_segment("sg_term").unwrap().text,
        "Acme will ship."
    );

    // Python accepts exactly 0.60.
    let vl_low = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::new(ScriptedChoiceJudge {
            local: true,
            reply: Some(json!({"q": {"choice": "set_topic", "confidence": 0.60}})),
        })),
        Some(vec!["assistant".to_owned()]),
    );
    let low_out = vl_low
        .observe(&seg(
            "sg_c4",
            "mic",
            10.0,
            12.0,
            "Assistant, new topic: hiring",
        ))
        .await;
    assert_eq!(low_out.command, "set_topic");
    assert_eq!(low_out.applied_ops, 1);

    // Local None response -> no crash, "none"
    let vl_none = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::new(ScriptedChoiceJudge {
            local: true,
            reply: None,
        })),
        Some(vec!["assistant".to_owned()]),
    );
    let none_out = vl_none
        .observe(&seg("sg_c5", "mic", 13.0, 15.0, "Assistant recap please"))
        .await;
    assert_eq!(none_out.command, "none");
    assert_eq!(none_out.applied_ops, 0);
}

/// 16. Loopback SSE agent performance budget test (`tools/perf/budgets.json`):
/// - `agent_ttft_overhead_p95_ms` <= 50 ms
/// - `agent_pass_overhead_p95_ms` <= 150 ms
#[tokio::test]
async fn perf_agent_loop_ttft_and_pass_overhead_over_loopback_sse() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use axum::Router;
    use axum::http::header;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use ow_ai::llm::client::ReqwestLlmClient;
    use ow_meeting::agent::{NativeAgentConfig, NativeAgentCore, PassBudgets};

    let turn_counter = Arc::new(AtomicUsize::new(0));
    let turn_counter_srv = Arc::clone(&turn_counter);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let ctr = Arc::clone(&turn_counter_srv);
            async move {
                let n = ctr.fetch_add(1, Ordering::AcqRel);
                let sse_body = if n.is_multiple_of(2) {
                    // Turn 1: stream one tool_call (`patch_state`)
                    concat!(
                        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"patch_state\",\"arguments\":\"{\\\"ops\\\":[{\\\"op\\\":\\\"set_topic\\\",\\\"text\\\":\\\"Perf\\\",\\\"evidence\\\":[\\\"sg_1\\\"]}]}\"}}]},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"cmpl_1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":12,\"total_tokens\":52}}\n\n",
                        "data: [DONE]\n\n"
                    )
                } else {
                    // Turn 2: stream final completion text
                    concat!(
                        "data: {\"id\":\"cmpl_2\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Done.\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"cmpl_2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":4,\"total_tokens\":64}}\n\n",
                        "data: [DONE]\n\n"
                    )
                };
                (
                    [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
                    sse_body,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback sse");
    let addr = listener.local_addr().expect("addr");
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut profile = builtin_profile("openai").expect("openai profile");
    profile.base_url = Some(format!("http://{addr}/v1"));

    let client: Arc<dyn TextLlmClient> =
        Arc::new(ReqwestLlmClient::new().expect("reqwest llm client"));
    let core = NativeAgentCore::new(
        client,
        NativeAgentConfig {
            profile,
            api_key: "sk-loopback-perf".to_owned(),
            // The synthetic server above implements Chat Completions SSE.
            // GPT-4o and newer models use the Responses protocol.
            model: "gpt-4".to_owned(),
            reasoning_level: None,
            budgets: PassBudgets::default(),
        },
    );
    core.initialize().await.expect("init native core");

    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_perf_sse", "SSE Perf"),
        None,
    ));
    store
        .append_segments(vec![seg("sg_1", "mic", 0.0, 1.0, "Perf check.")])
        .unwrap();

    let mut ttft_ms = Vec::with_capacity(15);
    let mut pass_ms = Vec::with_capacity(15);

    // 2 warmup passes + 15 measured passes
    for iter in 0..17 {
        let start = Instant::now();
        let first_tick_ms = Arc::new(std::sync::Mutex::new(None::<f64>));
        let first_tick_cb = Arc::clone(&first_tick_ms);
        let on_activity = Arc::new(move |_tick| {
            let mut guard = first_tick_cb.lock().unwrap();
            if guard.is_none() {
                *guard = Some(start.elapsed().as_secs_f64() * 1000.0);
            }
        });

        let host: Arc<dyn MeetingToolHost> = Arc::new(StoreToolHost::new(
            Arc::clone(&store),
            "perf_agent",
            Arc::new(DisabledReadSources),
        ));
        let res = core
            .run_pass(
                CheckpointPayload {
                    request_id: format!("perf_{iter}"),
                    state_snapshot: store.snapshot(),
                    recent_segments: Vec::new(),
                    new_segments: store.segments(),
                    is_polish: false,
                    is_consolidation: false,
                    is_note_taker: false,
                    note_adjustment: None,
                    report_views: Vec::new(),
                },
                host,
                Some(on_activity),
            )
            .await;
        let total_elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert!(res.ok, "SSE perf pass failed: {:?}", res.error);
        assert_eq!(res.tool_calls, 1);
        assert_eq!(res.turns, 2);

        if iter >= 2 {
            let ttft = first_tick_ms.lock().unwrap().unwrap_or(total_elapsed);
            ttft_ms.push(ttft);
            pass_ms.push(total_elapsed);
        }
    }

    ttft_ms.sort_by(f64::total_cmp);
    pass_ms.sort_by(f64::total_cmp);
    let p95_idx = ((ttft_ms.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(ttft_ms.len() - 1);
    let ttft_p95 = ttft_ms[p95_idx];
    let pass_p95 = pass_ms[p95_idx];

    eprintln!(
        "[PERF] loopback SSE native agent loop: agent_ttft_overhead_p95_ms = {ttft_p95:.3} ms (budget <= 50 ms), agent_pass_overhead_p95_ms = {pass_p95:.3} ms (budget <= 150 ms)"
    );
    assert!(
        ttft_p95 <= 50.0,
        "agent_ttft_overhead_p95_ms exceeded 50 ms budget: {ttft_p95:.3} ms"
    );
    assert!(
        pass_p95 <= 150.0,
        "agent_pass_overhead_p95_ms exceeded 150 ms budget: {pass_p95:.3} ms"
    );

    server_task.abort();
}
