//! Wave B golden-vector parity tests for `ow-meeting`.
//!
//! Replays deterministic cases covering:
//! - `tools/parity/cases/meeting.state.repair.py` (`repair_meeting_state`, `MeetingStateStore::repair`)
//! - `tools/parity/cases/meeting.state.review.py` (`update_review`, `citation_check`,
//!   `invalidate_citations`, role gates, and edit-triggered citation invalidation)
//! - `tools/parity/cases/meeting.diarize.assign.py` (`assign_segment_speakers`, LCG audio,
//!   loopback-only & pinned-segment guards, short-segment inheritance, degraded fallback)
//! - `tools/parity/cases/meeting.capture.health.py` (`CaptureHealth`, `compute_rms`,
//!   ITU-R BS.775 `mix_loopback_to_mono`, `should_try_stereo_loopback_fallback`,
//!   `resample_to_16k`, `MeetingClock`, `MeetingSpool`)
//! - `tools/parity/cases/meeting.voice_help.py` (`voice_command_guide`, `compile_wake_pattern`,
//!   `mentions_assistant`, `extract_topic`, `parse_spoken_correction`, `VoiceCommandListener`)
//! - `tools/parity/cases/meeting.agent.evidence.py` (`sanitize_evidence_ids` prefix/1-char repair,
//!   ambiguous twin refusal, `past:`/`file:` stripping)
//! - `tools/parity/cases/meeting.agent.scheduler.py` (`CheckpointScheduler` cadence, watermark
//!   seeding, backup failover, 3-failure offline transition)
//! - `tools/parity/cases/meeting.agent.typesafe_signals.py` (`detect_topic_shift` local-only judge
//!   and 0.72 probability threshold; `VoiceCommandListener` local-only judge guard)

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ow_ai::error::CancelToken;
use ow_ai::judge::FastJudge;
use ow_ai::llm::protocol::LlmUsage;
use ow_meeting::agent::tools::DisabledReadSources;
use ow_meeting::agent::{
    ActivityTick, AgentPassResult, CheckpointPayload, CheckpointScheduler, MeetingAgentCore,
    MeetingToolHost, SchedulerConfig, sanitize_evidence_ids,
};
use ow_meeting::capture::{
    AudioChannel, AudioFrame, CaptureHealth, MeetingClock, MeetingSpool, compute_rms,
    mix_loopback_to_mono, resample_to_16k, should_try_stereo_loopback_fallback,
};
use ow_meeting::diarize::{
    FakeSpeakerEmbedder, INHERIT_WINDOW_S, OnlineDiarizer, SpeakerEmbedder, assign_segment_speakers,
};
use ow_meeting::intel::voice::VOICE_COMMAND_CONFIDENCE;
use ow_meeting::intel::{
    DEFAULT_WAKE_NAMES, VoiceCommandListener, compile_wake_pattern, extract_topic,
    mentions_assistant, parse_spoken_correction, voice_command_guide,
};
use ow_meeting::state::{
    ActorType, CardItem, MeetingState, MeetingStateStore, StoredSegment, apply_single_op,
    repair_meeting_state,
};
use serde_json::{Value, json};
use tempfile::tempdir;

fn make_seg(
    id: &str,
    seq: i64,
    start_s: f64,
    end_s: f64,
    channel: &str,
    text: &str,
) -> StoredSegment {
    StoredSegment {
        id: id.to_owned(),
        seq,
        start_s,
        end_s,
        text: text.to_owned(),
        channel: channel.to_owned(),
        speaker_participant_id: None,
        speaker_label: None,
        speaker_pinned: false,
        speaker_source: "channel".to_owned(),
    }
}

fn lcg_samples_f32(count: usize, seed: u64) -> Vec<f32> {
    let mut state = seed;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let sample_i16 = ((state >> 48) as i32 - 32_768) as i16;
        out.push(f32::from(sample_i16) / 32_768.0);
    }
    out
}

struct RecordingJudge {
    local: bool,
    response: Option<Value>,
    calls: Mutex<Vec<Value>>,
}

impl RecordingJudge {
    fn new(local: bool, response: Option<Value>) -> Self {
        Self {
            local,
            response,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("judge calls").len()
    }
}

#[async_trait]
impl FastJudge for RecordingJudge {
    async fn judge(
        &self,
        state: &Value,
        _questions: &Value,
        _timeout_s: Option<f64>,
        _cancel: &CancelToken,
    ) -> Option<Value> {
        self.calls.lock().expect("judge calls").push(state.clone());
        self.response.clone()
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

struct ScriptedAgentCore {
    outcomes: Mutex<Vec<AgentPassResult>>,
    online: bool,
    seen_seqs: Mutex<Vec<Vec<i64>>>,
}

impl ScriptedAgentCore {
    fn new(outcomes: Vec<AgentPassResult>, online: bool) -> Self {
        Self {
            outcomes: Mutex::new(outcomes),
            online,
            seen_seqs: Mutex::new(Vec::new()),
        }
    }

    fn seen_seqs(&self) -> Vec<Vec<i64>> {
        self.seen_seqs.lock().expect("seen_seqs").clone()
    }
}

#[async_trait]
impl MeetingAgentCore for ScriptedAgentCore {
    async fn initialize(&self) -> ow_meeting::error::MeetingResult<()> {
        Ok(())
    }

    async fn probe_tools(&self) -> ow_meeting::error::MeetingResult<bool> {
        Ok(true)
    }

    async fn run_pass(
        &self,
        payload: CheckpointPayload,
        _host: Arc<dyn MeetingToolHost>,
        _on_activity: Option<Arc<dyn Fn(ActivityTick) + Send + Sync>>,
    ) -> AgentPassResult {
        self.seen_seqs
            .lock()
            .expect("seen_seqs")
            .push(payload.new_segments.iter().map(|s| s.seq).collect());
        let mut guard = self.outcomes.lock().expect("outcomes");
        if guard.is_empty() {
            AgentPassResult {
                ok: true,
                text: "ok".to_owned(),
                error: None,
                canceled: false,
                tool_calls: 1,
                turns: 1,
                usage: LlmUsage::default(),
            }
        } else {
            guard.remove(0)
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

#[test]
fn meeting_state_repair_golden_vectors_parity() {
    let mut state = MeetingState::new("m_repair", "Seed");
    state.title = "   ".to_owned();
    state.cards.clear();
    let mut dummy_segs = Vec::new();

    // Seed duplicate, whitespace-only, and dangling-evidence items (`meeting.state.repair.py`).
    state.cards.insert(
        "key_points".to_owned(),
        vec![
            CardItem {
                id: "it_1".to_owned(),
                card: "key_points".to_owned(),
                text: "Budget approved for the launch".to_owned(),
                data: json!({}),
                status: "proposed".to_owned(),
                author_type: "agent".to_owned(),
                author_id: Some("agent".to_owned()),
                pinned: false,
                confirmed: false,
                revision: 1,
                evidence: vec!["sg_1".to_owned(), "sg_missing".to_owned()],
                created_at: "2025-12-31T00:00:00Z".to_owned(),
                updated_at: "2025-12-31T00:00:00Z".to_owned(),
            },
            CardItem {
                id: "it_dup".to_owned(),
                card: "key_points".to_owned(),
                text: "  budget   APPROVED for the launch ".to_owned(),
                data: json!({}),
                status: "proposed".to_owned(),
                author_type: "agent".to_owned(),
                author_id: Some("agent".to_owned()),
                pinned: false,
                confirmed: false,
                revision: 1,
                evidence: vec!["sg_2".to_owned()],
                created_at: "2025-12-31T00:00:00Z".to_owned(),
                updated_at: "2025-12-31T00:00:00Z".to_owned(),
            },
            CardItem {
                id: "it_blank".to_owned(),
                card: "key_points".to_owned(),
                text: "   ".to_owned(),
                data: json!({}),
                status: "proposed".to_owned(),
                author_type: "agent".to_owned(),
                author_id: Some("agent".to_owned()),
                pinned: false,
                confirmed: false,
                revision: 1,
                evidence: vec!["sg_1".to_owned()],
                created_at: "2025-12-31T00:00:00Z".to_owned(),
                updated_at: "2025-12-31T00:00:00Z".to_owned(),
            },
        ],
    );

    // Add both valid and orphaned citation checks.
    assert!(
        apply_single_op(
            &mut state,
            &mut dummy_segs,
            ActorType::System,
            Some("verifier"),
            &json!({"op": "citation_check", "item_id": "it_1", "supported": true, "score": 0.9}),
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut dummy_segs,
            ActorType::System,
            Some("verifier"),
            &json!({"op": "citation_check", "item_id": "it_ghost", "supported": true, "score": 0.8}),
        )
        .ok
    );

    let known: HashSet<String> = ["sg_1".to_owned(), "sg_2".to_owned()].into_iter().collect();
    let repairs = repair_meeting_state(&mut state, &known);
    // 1 title + 2 dropped items (dup + blank) + 1 dangling evidence + 1 orphaned citation = 5.
    assert_eq!(repairs, 5);
    assert!(!state.title.trim().is_empty());
    assert_eq!(state.cards["key_points"].len(), 1);
    assert_eq!(state.cards["key_points"][0].id, "it_1");
    assert_eq!(state.cards["key_points"][0].evidence, vec!["sg_1"]);
    assert!(state.citation_checks.contains_key("it_1"));
    assert!(!state.citation_checks.contains_key("it_ghost"));
    // Repair is idempotent on an already-clean state.
    assert_eq!(repair_meeting_state(&mut state, &known), 0);

    // `MeetingStateStore::repair()` integrates with appended segments.
    let mut store_init = MeetingState::new("m_store_repair", "Temp");
    store_init.title.clear();
    let store = MeetingStateStore::new(store_init, None);
    store
        .append_segments(vec![make_seg("sg_1", 1, 0.0, 2.0, "mic", "Ship Friday")])
        .expect("append");
    assert!(store.repair() >= 1);
    assert!(!store.snapshot().title.trim().is_empty());
}

#[test]
fn meeting_state_review_and_citation_invalidation_parity() {
    let mut state = MeetingState::new("m_review", "Review Parity");
    let mut segs = vec![
        make_seg("sg_1", 1, 0.0, 3.0, "mic", "Send the paper links"),
        make_seg("sg_2", 2, 3.0, 6.0, "loopback", "Draft the renewal note"),
    ];

    let r1 = apply_single_op(
        &mut state,
        &mut segs,
        ActorType::Agent,
        Some("agent"),
        &json!({
            "op": "add_item",
            "card": "action_items",
            "text": "Send the paper links",
            "evidence": ["sg_1"]
        }),
    );
    assert!(r1.ok);
    let item_id = state.cards["action_items"][0].id.clone();

    let r2 = apply_single_op(
        &mut state,
        &mut segs,
        ActorType::Agent,
        Some("agent"),
        &json!({
            "op": "add_item",
            "card": "action_items",
            "text": "Draft the renewal note",
            "evidence": ["sg_2"]
        }),
    );
    assert!(r2.ok);
    let item2_id = state.cards["action_items"][1].id.clone();

    // Role gate: `citation_check` requires System (`meeting.state.review.py`).
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("host"),
            &json!({"op": "citation_check", "item_id": item_id, "supported": true, "score": 0.9}),
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("verifier"),
            &json!({"op": "citation_check", "item_id": item_id, "supported": true, "score": 0.9}),
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("verifier"),
            &json!({"op": "citation_check", "item_id": item2_id, "supported": true, "score": 0.85}),
        )
        .ok
    );

    // Role gate: `update_review` rejects Guest & Agent, accepts System & Host.
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Guest,
            Some("guest_1"),
            &json!({"op": "update_review", "status": "ready"}),
        )
        .ok
    );
    assert!(
        !apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Agent,
            Some("agent"),
            &json!({"op": "update_review", "status": "ready"}),
        )
        .ok
    );
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::System,
            Some("insight-review"),
            &json!({
                "op": "update_review",
                "status": "ready",
                "message": "Done",
                "items": [{
                    "id": "rv_a",
                    "item_id": item_id,
                    "prompt": "Was this agreed, or only proposed?",
                    "status": "open",
                    "score": 0.3,
                    "note": null,
                    "evidence": ["sg_1"]
                }]
            }),
        )
        .ok
    );
    assert_eq!(state.review.status, "ready");
    assert_eq!(state.review.items.len(), 1);

    // Host resolves review item with clarification note.
    assert!(
        apply_single_op(
            &mut state,
            &mut segs,
            ActorType::Host,
            Some("p_host"),
            &json!({
                "op": "update_review",
                "review_item_id": "rv_a",
                "item_status": "answered",
                "note": "Confirmed agreed"
            }),
        )
        .ok
    );
    assert_eq!(state.review.items[0].status, "answered");
    assert_eq!(
        state.review.items[0].note.as_deref(),
        Some("Confirmed agreed")
    );

    // Segment-scoped `invalidate_citations` invalidates only items citing `sg_1`.
    let inv = apply_single_op(
        &mut state,
        &mut segs,
        ActorType::Host,
        Some("p_host"),
        &json!({"op": "invalidate_citations", "segment_ids": ["sg_1"]}),
    );
    assert!(inv.ok);
    assert!(state.citation_checks[&item_id].invalidated);
    assert!(!state.citation_checks[&item2_id].invalidated);

    // Global `invalidate_citations` (no `segment_ids`) invalidates remaining checks.
    let inv_all = apply_single_op(
        &mut state,
        &mut segs,
        ActorType::System,
        Some("system"),
        &json!({"op": "invalidate_citations"}),
    );
    assert!(inv_all.ok);
    assert!(state.citation_checks[&item2_id].invalidated);
}

#[test]
fn meeting_diarize_assign_golden_vectors_parity() {
    let embedder = Arc::new(FakeSpeakerEmbedder::new());
    // Two orthogonal speaker signatures plus short/unembeddable audio.
    let pcm_a = lcg_samples_f32(16_000, 5);
    let pcm_b = lcg_samples_f32(16_000, 6);
    let pcm_short = lcg_samples_f32(1_600, 7); // < MIN_EMBED_SAMPLES (12800)
    embedder.push_embedding(vec![1.0, 0.0, 0.0, 0.0]);
    embedder.push_embedding(vec![0.0, 1.0, 0.0, 0.0]);

    let diarizer = OnlineDiarizer::new(Arc::clone(&embedder) as Arc<dyn SpeakerEmbedder>);
    let store = MeetingStateStore::new(MeetingState::new("m_assign", "Assign"), None);

    let mut segments = vec![
        make_seg("mic_1", 1, 0.0, 1.0, "mic", "My line"),
        make_seg("a", 2, 1.0, 2.0, "loopback", "Speaker one"),
        make_seg("b", 3, 2.5, 3.5, "loopback", "Speaker two"),
        make_seg("short_c", 4, 4.0, 4.2, "loopback", "Yeah"),
        StoredSegment {
            speaker_pinned: true,
            speaker_participant_id: Some("p_human".to_owned()),
            speaker_label: Some("Alice".to_owned()),
            speaker_source: "human".to_owned(),
            ..make_seg("pinned_d", 5, 5.0, 6.0, "loopback", "Pinned line")
        },
        make_seg(
            "far_short",
            6,
            4.0 + INHERIT_WINDOW_S + 5.0,
            20.0,
            "loopback",
            "Huh",
        ),
    ];

    let mut chunks = HashMap::new();
    chunks.insert("mic_1".to_owned(), pcm_a.clone());
    chunks.insert("a".to_owned(), pcm_a);
    chunks.insert("b".to_owned(), pcm_b);
    chunks.insert("short_c".to_owned(), pcm_short.clone());
    chunks.insert("pinned_d".to_owned(), lcg_samples_f32(16_000, 8));
    chunks.insert("far_short".to_owned(), pcm_short);

    assign_segment_speakers(&diarizer, &store, &mut segments, &chunks, 16_000);

    // Mic channel is never reassigned by loopback diarizer.
    assert_eq!(segments[0].speaker_participant_id, None);
    assert_eq!(segments[0].speaker_source, "channel");
    // Distinct loopback speakers get distinct cluster IDs and registered participants.
    assert!(segments[1].speaker_participant_id.is_some());
    assert!(segments[2].speaker_participant_id.is_some());
    assert_ne!(
        segments[1].speaker_participant_id,
        segments[2].speaker_participant_id
    );
    assert_eq!(segments[1].speaker_source, "diarizer");
    // Short segment within `INHERIT_WINDOW_S` inherits nearest labeled segment (`b`).
    assert_eq!(
        segments[3].speaker_participant_id,
        segments[2].speaker_participant_id
    );
    // Pinned segment is untouched.
    assert_eq!(
        segments[4].speaker_participant_id.as_deref(),
        Some("p_human")
    );
    assert_eq!(segments[4].speaker_source, "human");
    // Short segment beyond `INHERIT_WINDOW_S` stays unlabeled.
    assert_eq!(segments[5].speaker_participant_id, None);
    assert_eq!(store.snapshot().participants.len(), 2);
}

#[test]
fn meeting_capture_health_dsp_clock_and_spool_parity() {
    // `compute_rms` on silence vs steady amplitude (`meeting.capture.health.py`).
    assert_eq!(compute_rms(&[]), 0.0);
    assert_eq!(compute_rms(&vec![0.0; 4_000]), 0.0);
    let steady_rms = compute_rms(&vec![0.25; 4_000]);
    assert!((steady_rms - 0.25).abs() < 1e-6);

    // `a25-loopback-surround-mix`: ITU-R BS.775 downmix for 4.0 / 5.1 / 7.1 channels.
    assert_eq!(mix_loopback_to_mono(&[0.5, -0.5], 1), vec![0.5, -0.5]);
    let stereo = mix_loopback_to_mono(&[0.4, 0.2, -0.2, 0.6], 2);
    assert!((stereo[0] - 0.3).abs() < 1e-6);
    assert!((stereo[1] - 0.2).abs() < 1e-6);
    // 5.1 frame [FL=0, FR=0, FC=1.0, LFE=0.5, SL=0, SR=0]: center channel preserved without LFE attenuation.
    let mix_51 = mix_loopback_to_mono(&[0.0, 0.0, 1.0, 0.5, 0.0, 0.0], 6);
    assert_eq!(mix_51.len(), 1);
    assert!(mix_51[0] > 0.5);

    // `a25-stereo-fallback-for-surround-only`.
    assert!(!should_try_stereo_loopback_fallback(1));
    assert!(!should_try_stereo_loopback_fallback(2));
    assert!(should_try_stereo_loopback_fallback(6));
    assert!(should_try_stereo_loopback_fallback(8));

    // Resampling 48 kHz -> 16 kHz reduces sample count by 3x.
    let tone_48k = vec![0.2f32; 4_800];
    let resampled = resample_to_16k(&tone_48k, 48_000);
    assert_eq!(resampled.len(), 1_600);

    // `CaptureHealth` defaults and `MeetingClock` pause/resume.
    let health = CaptureHealth::default();
    assert!(!health.mic_active && !health.loopback_active);
    let mut clock = MeetingClock::start_now();
    assert!(!clock.is_paused());
    clock.pause();
    assert!(clock.is_paused());
    let paused_t = clock.elapsed_s();
    clock.resume();
    assert!(!clock.is_paused());
    assert!(clock.elapsed_s() >= paused_t);

    // `MeetingSpool` writes, commits, and finalizes WAV files cleanly.
    let tmp = tempdir().expect("tmp");
    let spool =
        MeetingSpool::open(tmp.path(), "m_health", "Health Spool", false).expect("open spool");
    let frame = AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.1; 1_600],
        start_s: 0.0,
        end_s: 0.1,
    };
    let rec = spool.write_chunk(&frame).expect("write chunk");
    spool.mark_chunk_committed(&rec.id).expect("commit");
    assert_eq!(spool.manifest().chunks.len(), 1);
    let (mic_wav, loop_wav) = spool.finalize().expect("finalize");
    assert!(mic_wav.expect("mic wav").is_file());
    assert!(loop_wav.is_none());
}

#[test]
fn meeting_voice_help_and_wake_pattern_golden_vectors_parity() {
    // Default wake names preserve OpenWhisper identity (`a29-wake-names-from-identity`).
    assert!(DEFAULT_WAKE_NAMES.contains(&"openwhisper"));
    assert!(DEFAULT_WAKE_NAMES.contains(&"open whisper"));
    assert!((VOICE_COMMAND_CONFIDENCE - 0.65).abs() < 1e-9);

    // `voice_command_guide` deduplicates "OpenWhisper" / "open whisper" and skips blank entries
    // (`meeting.voice_help.py`).
    let default_guide = voice_command_guide(&[]);
    let default_names = default_guide["wake_names"].as_array().expect("wake_names");
    assert!(default_names.iter().any(|v| v == "OpenWhisper"));
    assert!(
        !default_guide["examples"]
            .as_array()
            .expect("examples")
            .is_empty()
    );

    let deduped = voice_command_guide(&[
        "  Open   Whisper  ".to_owned(),
        "OPENWHISPER".to_owned(),
        "open whisper".to_owned(),
        "scribe".to_owned(),
        "assistant".to_owned(),
        "Assistant".to_owned(),
        "  ".to_owned(),
    ]);
    let names: Vec<&str> = deduped["wake_names"]
        .as_array()
        .expect("arr")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(names.iter().filter(|&&n| n == "OpenWhisper").count(), 1);
    assert_eq!(
        names
            .iter()
            .filter(|&&n| n.eq_ignore_ascii_case("assistant"))
            .count(),
        1
    );
    assert!(names.contains(&"scribe"));

    // Wake pattern matching (`compile_wake_pattern` + `mentions_assistant`).
    let pat = compile_wake_pattern(&["open whisper".to_owned(), "note taker".to_owned()]);
    assert!(mentions_assistant(
        "OpenWhisper, mark that as a decision",
        pat.as_ref()
    ));
    assert!(mentions_assistant("Hey open-whisper recap", pat.as_ref()));
    assert!(mentions_assistant("notetaker add an action", pat.as_ref()));
    assert!(!mentions_assistant(
        "Let's talk about whispers",
        pat.as_ref()
    ));
    assert!(!mentions_assistant("   ", pat.as_ref()));

    // Topic extraction & spoken correction parsing.
    assert_eq!(
        extract_topic("Assistant, new topic: Q3 rollout please.").as_deref(),
        Some("Q3 rollout")
    );
    assert_eq!(
        extract_topic("We're moving on to pricing!").as_deref(),
        Some("pricing")
    );
    assert_eq!(
        parse_spoken_correction("Note taker, replace Acme with Acme Labs."),
        Some(("Acme".to_owned(), "Acme Labs".to_owned()))
    );
    assert_eq!(parse_spoken_correction("replace Acme with acme"), None);
}

#[test]
fn meeting_agent_evidence_repair_golden_vectors_parity() {
    // Exact vectors from `tools/parity/cases/meeting.agent.evidence.py`.
    let known: HashSet<String> = [
        "sg_5f2c721de88ac0aa2321",
        "sg_e991e94d6decd27d036a",
        "sg_025f2c0b2c30e3e8dcb3",
        "sg_5f2c721de88ac0aa2329",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    // Unambiguous truncated prefix repairs to the unique matching segment ID.
    assert_eq!(
        sanitize_evidence_ids(&["sg_e991e94d6decd27d03".to_owned()], &known),
        vec!["sg_e991e94d6decd27d036a"]
    );
    // Unambiguous 1-char typo repairs to the unique matching segment ID.
    assert_eq!(
        sanitize_evidence_ids(&["sg_025f2c0b2c30e3e8dcb4".to_owned()], &known),
        vec!["sg_025f2c0b2c30e3e8dcb3"]
    );
    // Ambiguous truncated prefix matching two IDs (`...2321` and `...2329`) is refused.
    assert!(sanitize_evidence_ids(&["sg_5f2c721de88ac0aa23".to_owned()], &known).is_empty());
    // Unrelated ID is refused.
    assert!(sanitize_evidence_ids(&["sg_ffffffffffffffffffff".to_owned()], &known).is_empty());
    // Foreign refs (`past:...`, `file:...`) and non-`sg_` refs are stripped while keeping valid IDs.
    assert_eq!(
        sanitize_evidence_ids(
            &[
                "sg_5f2c721de88ac0aa2321".to_owned(),
                "past:m_old:sg_1".to_owned(),
                "file:notes.md".to_owned(),
                "q_123".to_owned(),
                "sg_".to_owned(),
            ],
            &known
        ),
        vec!["sg_5f2c721de88ac0aa2321"]
    );
    // Twin IDs both 1 edit away from `...aaac`: margin/uniqueness guard refuses both.
    let twins: HashSet<String> = ["sg_aaaaaaaaaaaaaaaaaaaa", "sg_aaaaaaaaaaaaaaaaaaab"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert!(sanitize_evidence_ids(&["sg_aaaaaaaaaaaaaaaaaaac".to_owned()], &twins).is_empty());
    // Duplicate IDs after repair are deduplicated while preserving order.
    assert_eq!(
        sanitize_evidence_ids(
            &[
                "sg_025f2c0b2c30e3e8dcb4".to_owned(),
                "sg_025f2c0b2c30e3e8dcb3".to_owned(),
                "sg_e991e94d6decd27d03".to_owned(),
            ],
            &known
        ),
        vec!["sg_025f2c0b2c30e3e8dcb3", "sg_e991e94d6decd27d036a"]
    );
}

#[tokio::test]
async fn meeting_agent_scheduler_and_typesafe_signals_golden_vectors_parity() {
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("m_sched", "Scheduler Parity"),
        None,
    ));
    store
        .append_segments(vec![
            make_seg("sg_1", 1, 0.0, 2.0, "mic", "Quarterly budget forecast"),
            make_seg("sg_2", 2, 2.0, 4.0, "mic", "Revenue pipeline and margins"),
        ])
        .expect("append initial");

    // 1. Cloud FastJudge is rejected at construction (`a29-local-meeting-judgments` /
    //    `meeting.agent.typesafe_signals.py`): `detect_topic_shift` never calls it and returns false.
    let cloud_judge = Arc::new(RecordingJudge::new(false, Some(json!({"q": 0.99}))));
    let core_cloud = Arc::new(ScriptedAgentCore::new(vec![], true));
    let sched_cloud = CheckpointScheduler::new(
        Arc::clone(&store),
        core_cloud,
        Arc::new(DisabledReadSources),
        Some(Arc::clone(&cloud_judge) as Arc<dyn FastJudge>),
        SchedulerConfig::default(),
    );
    assert!(
        !sched_cloud
            .detect_topic_shift(&store.segments(), "Budget")
            .await
    );
    assert_eq!(cloud_judge.call_count(), 0);

    // 2. Local FastJudge enforces the 0.72 topic-shift probability threshold & skips empty segments.
    let local_shift = Arc::new(RecordingJudge::new(true, Some(json!({"q": 0.91}))));
    let sched_local = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::new(ScriptedAgentCore::new(vec![], true)),
        Arc::new(DisabledReadSources),
        Some(Arc::clone(&local_shift) as Arc<dyn FastJudge>),
        SchedulerConfig::default(),
    );
    assert!(!sched_local.detect_topic_shift(&[], "Budget").await);
    assert_eq!(local_shift.call_count(), 0);
    assert!(
        sched_local
            .detect_topic_shift(&store.segments(), "Budget")
            .await
    );
    assert_eq!(local_shift.call_count(), 1);

    let local_no_shift = Arc::new(RecordingJudge::new(true, Some(json!({"q": 0.71}))));
    let sched_no_shift = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::new(ScriptedAgentCore::new(vec![], true)),
        Arc::new(DisabledReadSources),
        Some(local_no_shift as Arc<dyn FastJudge>),
        SchedulerConfig::default(),
    );
    assert!(
        !sched_no_shift
            .detect_topic_shift(&store.segments(), "Budget")
            .await
    );

    // 3. Scheduler watermark seeding, cadence gating, 3-failure offline transition, and backup switch
    //    (`meeting.agent.scheduler.py`).
    let failing_core = Arc::new(ScriptedAgentCore::new(
        vec![
            AgentPassResult::failure("boom 1", false, LlmUsage::default()),
            AgentPassResult::failure("boom 2", false, LlmUsage::default()),
            AgentPassResult::failure("boom 3", false, LlmUsage::default()),
        ],
        true,
    ));
    let sched = CheckpointScheduler::new(
        Arc::clone(&store),
        Arc::clone(&failing_core) as Arc<dyn MeetingAgentCore>,
        Arc::new(DisabledReadSources),
        None,
        SchedulerConfig {
            min_segments_per_checkpoint: 3,
            min_interval: Duration::from_secs(60),
            max_consecutive_failures: 3,
            ..SchedulerConfig::default()
        },
    );

    // Below `min_segments_per_checkpoint` (2 < 3) without `force`: does not run.
    assert!(sched.run_checkpoint(false, None, None).await.is_none());

    // Seeding watermark advances cursor past sg_1..sg_2 (`a24-insights-on-after-approval`).
    assert_eq!(sched.seed_watermark_to_current(), 2);
    assert!(sched.pending_segments().is_empty());

    // Add 1 new segment (`sg_3`): forced passes fail 3 times -> scheduler goes offline and keeps cursor at 2.
    store
        .append_segments(vec![make_seg("sg_3", 3, 5.0, 7.0, "mic", "Hiring plan")])
        .expect("append sg_3");
    for _ in 0..3 {
        let res = sched.run_checkpoint(true, None, None).await.expect("ran");
        assert!(!res.ok);
    }
    let h_off = sched.health();
    assert!(!h_off.online);
    assert_eq!(h_off.consecutive_failures, 3);
    assert_eq!(h_off.delivered_seq, 2);

    // Switching to backup core resets failures and restores online health; next forced run advances cursor to 3.
    let backup = Arc::new(ScriptedAgentCore::new(vec![], true));
    sched.switch_to_backup(Arc::clone(&backup) as Arc<dyn MeetingAgentCore>, false);
    assert!(sched.health().online);
    assert!(sched.health().using_backup);
    let ok_res = sched
        .run_checkpoint(true, None, None)
        .await
        .expect("backup ran");
    assert!(ok_res.ok);
    assert_eq!(sched.health().delivered_seq, 3);
    assert_eq!(backup.seen_seqs(), vec![vec![3]]);

    // 4. `VoiceCommandListener` rejects cloud FastJudge (`a29-local-meeting-judgments`):
    //    wake word triggers unavailable feedback without calling the cloud judge or applying ops.
    let cloud_voice_judge = Arc::new(RecordingJudge::new(
        false,
        Some(json!({"q": {"choice": "mark_decision", "confidence": 0.95}})),
    ));
    let listener_cloud = VoiceCommandListener::new(
        Arc::clone(&store),
        Some(Arc::clone(&cloud_voice_judge) as Arc<dyn FastJudge>),
        None,
    );
    let seg_cmd = make_seg(
        "sg_4",
        4,
        8.0,
        10.0,
        "mic",
        "OpenWhisper, mark that as a decision.",
    );
    let out = listener_cloud.observe(&seg_cmd).await;
    assert!(out.triggered);
    assert_eq!(out.applied_ops, 0);
    assert_eq!(cloud_voice_judge.call_count(), 0);
    assert_eq!(
        out.feedback.as_ref().map(|f| f.phase.as_str()),
        Some("unavailable")
    );
}
