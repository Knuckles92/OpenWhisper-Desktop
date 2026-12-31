//! Comprehensive P3 E2E test suite verifying all Tauri desktop shell parity fixes:
//! 1. Dictation failure recovery, `failed_recording` persistence, refused-preview no-fallback, Command Mode abort, DB fallback copy_last_raw
//! 2. Installed CLI agent cleanup scope isolation (`a04-agent-cleanup-scope`), DB app_styles/cleanup_rules LLM unification, real AgentDiscovery probing
//! 3. Real TLS SAS pairing + host approval event + ManualRecordSync upload/bring-back + LoopbackMcpListener + startup pairing restore
//! 4. Live meeting busy gates, SpeechScheduler lease, mic/loopback audio levels, status on meeting:updated, real OpenAI speaker pass, Q&A, clean shutdown drain
//! 5. Real updater `prepare_transaction` + helper launcher + `--update-health` (both CLI forms)
//! 6. MCP `apply_raw_settings_changes` allowlist, 11 overlay looks + `overlayLabelParts`, persisted history annotations + `personalize_ui_meta.json`
//! 7. `HotkeyRuntime` dispatch via `FakeHotkeyBackend` (cancel, enable_disable, cycle_language, capture suspension, hands_free_latch from settings)
//! 8. Single-instance wake IPC (`a01-single-instance-every-platform`)
//! 9. Walkthrough busy gates/pause status/disk meta compaction & Upload queue failure/personalization/stats

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use common::{build_harness, make_harness, make_test_paths};
use openwhisper_app_lib::adapters::discover_installed_agents_with;
use openwhisper_app_lib::bootstrap::{
    BootstrapError, BootstrapOptions, maybe_run_update_health, run_bootstrap,
};
use openwhisper_app_lib::controller::{
    AppController, AppControllerDeps, RecordingEventEmitter, UiAppSettingsPatch,
    UiAppStyleRuleInput, UiCleanupRuleInput, UiDictionaryEntryInput, UiOverlayLabelParts,
    UiUploadFileInput,
};
use openwhisper_app_lib::hotkeys_runtime::{
    BINDING_CANCEL, BINDING_CYCLE_LANGUAGE, BINDING_ENABLE_DISABLE, BINDING_RECORD_TOGGLE,
    BINDING_SCRATCHPAD,
};
use openwhisper_app_lib::servers::ServerPortOverrides;
use ow_ai::agents::{
    AgentDiscovery, AgentModel, InstalledAgent, InstalledAgentRunner, PassOutcome, PassRequest,
    ProbeOutput, ProcessProbe,
};
use ow_ai::llm::client::MockLlmClient;
use ow_audio::{
    FakeAudioBackend, FakeAudioSource, FakePlaybackBackend, JournalConfig, RecordingJournal,
};
use ow_core::{AppSettings, DictationState, RecordingOverlayLook, RecordingTriggerMode};
use ow_db::Database;
use ow_engine::backend::{FakeSpeechBackend, SpeechBackend};
use ow_engine::{EngineError, Transcript};
use ow_meeting::capture::{AudioChannel, AudioFrame, FakeMeetingAudioPort};
use ow_meeting::consent::{ConsentDecision, ScriptedConsentGate};
use ow_meeting::diarize::{CloudSpeakerTurn, OpenAiSpeakerUploader};
use ow_platform::autopaste::FakeSyntheticKeys;
use ow_platform::clipboard::{ClipboardPort, FakeClipboard};
use ow_platform::components::{ComponentLeases, ComponentStore, sha256_bytes_hex};
use ow_platform::credentials::MemoryCredentialStore;
use ow_platform::focus::{CaretContext, FakeFocusContext, FocusSnapshot};
use ow_platform::hotkeys::{FakeHotkeyBackend, HotkeyEvent, HotkeyEventKind, Vocabulary};
use ow_platform::single_instance::SingleInstanceOptions;
use ow_platform::updater::{
    DEFAULT_APP_ID, JournalContext, TransactionState, UpdateJournal, save_journal,
};
use ow_remote::mcp_session::McpListenerPort;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

// ---------------------------------------------------------------------------
// Test Helpers & Fakes
// ---------------------------------------------------------------------------

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Build a valid uncompressed (STORE) ZIP archive in memory without extra dev-dependencies.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn push_speech_text(speech: &FakeSpeechBackend, text: &str) {
    speech.push_response(Ok(Transcript {
        text: text.to_owned(),
        ..Transcript::default()
    }));
}

// Starting capture schedules the fake microphone on another thread. Wait for
// samples from this take before asking Stop to publish its audio journal.
fn start_and_wait_for_audio(events: &RecordingEventEmitter, start: impl FnOnce()) {
    let first = events.events().len();
    start();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !events.events()[first..].iter().any(|(name, payload)| {
        name == "audio:level"
            && payload["source"] == "mic"
            && payload["peak"].as_f64().is_some_and(|v| v > 0.0)
    }) {
        assert!(
            std::time::Instant::now() < deadline,
            "No fake microphone audio"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct CapturingAgentRunner {
    captured: Mutex<Vec<PassRequest>>,
    cancel_during_pass: std::sync::Weak<AppController>,
    response_text: String,
}

impl CapturingAgentRunner {
    fn new(response: impl Into<String>) -> Self {
        Self {
            captured: Mutex::new(Vec::new()),
            cancel_during_pass: std::sync::Weak::new(),
            response_text: response.into(),
        }
    }

    fn take_requests(&self) -> Vec<PassRequest> {
        std::mem::take(&mut *self.captured.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl InstalledAgentRunner for CapturingAgentRunner {
    async fn probe(&self, _agent_id: &str) -> Option<InstalledAgent> {
        None
    }

    async fn list_models(&self, _agent_id: &str) -> Vec<AgentModel> {
        Vec::new()
    }

    async fn run_pass(&self, req: PassRequest) -> PassOutcome {
        if let Some(ctrl) = self.cancel_during_pass.upgrade() {
            assert_eq!(ctrl.get_dictation_state(), DictationState::CleaningUp);
            ctrl.cancel_dictation().unwrap();
            ctrl.cancel_dictation().unwrap();
            // Deliberately return a late success even though Cancel reached the runner.
            assert!(req.cancel.is_cancelled());
        }
        self.captured.lock().unwrap().push(req);
        PassOutcome {
            ok: true,
            text: self.response_text.clone(),
            error: String::new(),
            usage: Value::Null,
            canceled: false,
        }
    }
}

struct FakeVersionProbe;

#[async_trait::async_trait]
impl ProcessProbe for FakeVersionProbe {
    async fn run(
        &self,
        _program: &std::path::Path,
        args: &[String],
        _timeout: Duration,
    ) -> ProbeOutput {
        if args.first().map(String::as_str) == Some("--version") {
            ProbeOutput {
                exit_code: Some(0),
                stdout: "2.4.1\n".to_owned(),
                stderr: String::new(),
            }
        } else {
            ProbeOutput {
                exit_code: Some(0),
                stdout: r#"{"loggedIn":true,"email":"dev@example.com"}"#.to_owned(),
                stderr: String::new(),
            }
        }
    }
}

struct FakeOpenAiSpeakerUploader {
    calls: AtomicUsize,
}

impl FakeOpenAiSpeakerUploader {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl OpenAiSpeakerUploader for FakeOpenAiSpeakerUploader {
    async fn identify_speakers(
        &self,
        _system_audio_path: &std::path::Path,
    ) -> Result<Vec<CloudSpeakerTurn>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![CloudSpeakerTurn {
            speaker: "Speaker A".to_owned(),
            start_s: 0.0,
            end_s: 5.0,
        }])
    }
}

fn write_test_wav(path: &std::path::Path, duration_ms: u32) {
    let sample_rate = 16_000u32;
    let num_samples = (sample_rate as usize * duration_ms as usize) / 1000;
    let mut pcm = Vec::with_capacity(num_samples * 2);
    for i in 0..num_samples {
        let t = i as f32 / sample_rate as f32;
        let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    let data_len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    fs::write(path, wav).expect("write test wav");
}

// ---------------------------------------------------------------------------
// 1. Dictation failure recovery, refused preview, Command Mode abort, DB copy_last_raw
// ---------------------------------------------------------------------------

#[test]
fn dictation_engine_error_persists_failed_recording_and_recovers_journal() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // 1. Engine failure persists a `failed_recording` row instead of losing audio.
    harness
        .speech
        .push_response(Err(EngineError::Inference("simulated gpu OOM".to_owned())));
    start_and_wait_for_audio(&harness.emitter, || {
        ctrl.start_dictation().unwrap();
    });
    let err = ctrl
        .stop_dictation()
        .expect_err("engine failure must return Err");
    assert!(err.to_string().contains("simulated gpu OOM"));
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);

    let failed_rows = ctrl
        .query_history(openwhisper_app_lib::controller::UiHistoryQuery {
            source: Some("failed_recording".to_owned()),
            ..Default::default()
        })
        .expect("query failed_recording rows");
    assert_eq!(
        failed_rows.len(),
        1,
        "failed transcription must persist a failed_recording row"
    );
    assert!(
        failed_rows[0].audio_path.is_some(),
        "failed_recording row must retain audio_path for retry"
    );

    // 2. Startup `recover_unacknowledged_recordings` salvages an unacknowledged journal.
    let jcfg = JournalConfig::for_output_file(&ctrl.paths().recorded_audio_file());
    let mut journal = RecordingJournal::start(jcfg, None).expect("start unacknowledged journal");
    let pcm_i16: Vec<i16> = (0..1600i16).map(|i| (i % 200) * 40).collect();
    assert!(journal.append_i16(&pcm_i16));
    let _ = journal.finish(Some(Duration::from_secs(2)));
    let _ = journal.close_preserve().expect("preserve journal");

    let recovered = ctrl.recover_unacknowledged_recordings();
    assert!(
        !recovered.is_empty(),
        "startup journal recovery must salvage unacknowledged recordings"
    );
    assert_eq!(recovered[0].source, "failed_recording");

    // 3. Command Mode refusal aborts cleanly without pasting or saving spoken instruction to history.
    push_speech_text(&harness.speech, "rewrite this angrily");
    let history_before = ctrl
        .query_history(Default::default())
        .expect("history before")
        .len();
    harness.clipboard.write_text("existing clip").unwrap();
    start_and_wait_for_audio(&harness.emitter, || {
        ctrl.start_command_dictation().unwrap();
    });
    let cmd_res = ctrl
        .stop_dictation()
        .expect("command refusal returns Ok(Idle, None)");
    assert_eq!(cmd_res.state, DictationState::Idle);
    let command_events = harness.emitter.events();
    assert!(
        command_events
            .iter()
            .any(|(n, p)| n == "overlay:state" && p["state"] == "CommandMode")
    );
    assert!(command_events.iter().any(|(n, p)| n == "overlay:state"
        && p["state"] == "CleaningUp"
        && p["cleaningLabel"] == "Rewriting..."));
    assert!(
        cmd_res.entry.is_none(),
        "refused Command Mode must NOT save spoken instruction into history"
    );
    let history_after = ctrl
        .query_history(Default::default())
        .expect("history after")
        .len();
    assert_eq!(history_before, history_after);
    assert_eq!(
        harness.clipboard.read_text().unwrap().as_deref(),
        Some("existing clip"),
        "refused Command Mode must NOT overwrite clipboard or auto-paste"
    );

    // 4. `copy_last_raw_dictation` falls back to DB history when volatile cache is empty.
    ctrl.save_scratchpad_entry(
        "Saved".to_owned(),
        "persisted raw dictation text".to_owned(),
    )
    .expect("save entry");
    let copied = ctrl
        .copy_last_raw_dictation()
        .expect("copy_last_raw_dictation");
    assert_eq!(copied.as_deref(), Some("persisted raw dictation text"));

    // 5. Refused preview (`a04-refused-preview-no-fallback`) emits MomentNotice without stale text.
    push_speech_text(&harness.speech, "");
    start_and_wait_for_audio(&harness.emitter, || {
        ctrl.start_dictation().unwrap();
    });
    let empty_res = ctrl.stop_dictation().expect("stop empty dictation");
    assert!(empty_res.entry.is_none());
    assert!(
        harness.emitter.events().iter().any(|(name, payload)| {
            name == "overlay:state"
                && payload.get("state").and_then(Value::as_str) == Some("MomentNotice")
        }),
        "empty transcript must emit overlay MomentNotice"
    );
}

// ---------------------------------------------------------------------------
// 2. Installed CLI agent scope isolation + DB app_styles/cleanup_rules + AgentDiscovery probe
// ---------------------------------------------------------------------------

#[test]
fn installed_agent_scope_is_strictly_isolated_and_builtin_llm_uses_db_rules() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // Seed sensitive focus context + dictionary + DB app_style + DB cleanup_rule.
    harness.focus.set_current(Some(FocusSnapshot {
        app_id: "com.slack.Slack".to_owned(),
        app_name: "Slack".to_owned(),
        window_title: "Secret #exec-channel".to_owned(),
        pid: 42,
        category: ow_platform::focus::AppCategory::Work,
        is_self: false,
        selected_text: Some("TOP_SECRET_SELECTION_DO_NOT_LEAK".to_owned()),
        caret_context: Some(CaretContext {
            before_caret: Some("SECRET_BEFORE_CARET".to_owned()),
            after_caret: Some("SECRET_AFTER_CARET".to_owned()),
            is_password_field: false,
        }),
        ..FocusSnapshot::default()
    }));

    ctrl.upsert_dictionary_entry(UiDictionaryEntryInput {
        id: None,
        phrase: "acmecorp".to_owned(),
        replacement: "SECRET_DICT_REPLACEMENT".to_owned(),
        case_sensitive: false,
        notes: None,
    })
    .expect("upsert dict");
    ctrl.upsert_app_style(UiAppStyleRuleInput {
        id: None,
        app_name: "Slack".to_owned(),
        category: "Chat".to_owned(),
        tone: "Casual".to_owned(),
        custom_instruction: "SECRET_SLACK_STYLE_DIRECTIVE".to_owned(),
        enabled: true,
    })
    .expect("upsert app style");
    ctrl.upsert_cleanup_rule(UiCleanupRuleInput {
        id: None,
        name: "My Rule".to_owned(),
        instruction: "SECRET_LEARNED_CLEANUP_RULE".to_owned(),
        source: "learned".to_owned(),
        enabled: true,
    })
    .expect("upsert cleanup rule");

    // Configure approved installed-agent cleanup + inject capturing runner.
    let agent_runner = Arc::new(CapturingAgentRunner::new("Cleaned by CLI agent."));
    ctrl.set_installed_agent_runner(Some(agent_runner.clone()));
    ctrl.patch_core_settings(
        serde_json::json!({"transcript_cleanup_reasoning":"ultra"})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    ctrl.update_settings(UiAppSettingsPatch {
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .expect("enable cleanup");
    let applied = ctrl
        .apply_cleanup_runner(
            "installed-agent".to_owned(),
            "claude-sonnet-4-5".to_owned(),
            Some("claude_code".to_owned()),
            true,
        )
        .expect("apply installed agent");
    assert!(applied.applied);

    push_speech_text(&harness.speech, "hello acmecorp world");
    start_and_wait_for_audio(&harness.emitter, || {
        ctrl.start_dictation().unwrap();
    });
    let res = ctrl.stop_dictation().expect("stop dictation");
    assert_eq!(
        res.entry.as_ref().map(|e| e.text.as_str()),
        Some("Cleaned by CLI agent.")
    );

    let reqs = agent_runner.take_requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].effort, "max");
    assert_eq!(
        ctrl.get_core_settings()["transcript_cleanup_reasoning"],
        "ultra"
    );
    let combined = format!("{}\n{}", reqs[0].system_prompt, reqs[0].user_prompt);
    assert!(
        !combined.contains("TOP_SECRET_SELECTION_DO_NOT_LEAK"),
        "installed-agent must NEVER receive selected text"
    );
    assert!(
        !combined.contains("SECRET_BEFORE_CARET"),
        "installed-agent must NEVER receive caret context"
    );
    assert!(
        !combined.contains("SECRET_DICT_REPLACEMENT"),
        "installed-agent must NEVER receive local dictionary substitutions"
    );
    assert!(
        !combined.contains("SECRET_SLACK_STYLE_DIRECTIVE"),
        "installed-agent must NEVER receive local app styles"
    );
    assert!(
        !combined.contains("SECRET_LEARNED_CLEANUP_RULE"),
        "installed-agent must NEVER receive local cleanup rules"
    );

    // Now test AgentDiscovery::probe_agent reports exact probed semantic version (not "installed").
    let mut candidates = BTreeMap::new();
    candidates.insert(
        "claude_code".to_owned(),
        vec![std::path::PathBuf::from("/fake/claude")],
    );
    let discovery = Arc::new(AgentDiscovery::with_candidates(
        Arc::new(FakeVersionProbe),
        candidates,
    ));
    let probed = discover_installed_agents_with(discovery);
    let claude = probed
        .iter()
        .find(|a| a.id == "claude_code")
        .expect("claude_code spec");
    assert!(claude.available);
    assert_eq!(claude.version.as_deref(), Some("2.4.1"));
}

#[test]
fn builtin_llm_cleanup_applies_db_app_styles_and_cleanup_rules() {
    let temp = TempDir::new().expect("temp dir");
    let paths = make_test_paths(temp.path());
    let audio = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16_000,
        channels: 1,
    }));
    audio.set_scripted_pacing(320, Duration::from_millis(2));
    let speech = Arc::new(FakeSpeechBackend::ready());
    let mock_llm = Arc::new(MockLlmClient::new());
    mock_llm.push_text_reply("Cleaned with DB style and rule.");
    let focus = Arc::new(FakeFocusContext::new(Some(FocusSnapshot {
        app_id: "com.slack.Slack".to_owned(),
        app_name: "Slack".to_owned(),
        window_title: "#general".to_owned(),
        pid: 7,
        category: ow_platform::focus::AppCategory::Work,
        is_self: false,
        ..FocusSnapshot::default()
    })));
    let creds = Arc::new(MemoryCredentialStore::new());

    let events = Arc::new(RecordingEventEmitter::new());
    let ctrl = AppController::new_with_fakes(AppControllerDeps {
        paths: paths.clone(),
        settings: AppSettings::default(),
        database: Database::in_memory().unwrap(),
        audio_backend: audio,
        playback_backend: Arc::new(FakePlaybackBackend::new()),
        speech_backend: speech.clone(),
        llm_client: Some(mock_llm.clone()),
        clipboard: Arc::new(FakeClipboard::new()),
        synthetic_keys: Arc::new(FakeSyntheticKeys::new()),
        focus_context: focus,
        credential_store: creds,
        hotkey_backend: Arc::new(FakeHotkeyBackend::new(Vocabulary::Windows)),
        meeting_audio_port: Arc::new(FakeMeetingAudioPort::new()),
        meeting_consent_gate: Arc::new(ScriptedConsentGate::with_insights_sequence(vec![])),
        desktop_consent_gate: None,
        action_secrets: None,
        action_links: None,
        action_clipboard: None,
        action_agents: None,
        action_consent: None,
        component_store: ComponentStore::new(&paths.runtimes_dir, ComponentLeases::new()),
        single_instance_guard: None,
        bootstrap_report: Default::default(),
        event_emitter: events.clone(),
        persist_settings: false,
        remote_discovery_targets: Box::new(Vec::new),
    });

    ctrl.set_api_key("openai", "sk-test-123456").unwrap();
    ctrl.update_settings(UiAppSettingsPatch {
        cleanup_enabled: Some(true),
        cleanup_provider: Some("openai".to_owned()),
        cleanup_model: Some("gpt-4o-mini".to_owned()),
        ..Default::default()
    })
    .unwrap();
    ctrl.upsert_app_style(UiAppStyleRuleInput {
        id: None,
        app_name: "Slack".to_owned(),
        category: "Chat".to_owned(),
        tone: "Casual".to_owned(),
        custom_instruction: "Use crisp bullets for Slack.".to_owned(),
        enabled: true,
    })
    .unwrap();
    ctrl.upsert_cleanup_rule(UiCleanupRuleInput {
        id: None,
        name: "No Filler".to_owned(),
        instruction: "Always expand API abbreviations.".to_owned(),
        source: "user".to_owned(),
        enabled: true,
    })
    .unwrap();

    push_speech_text(&speech, "hello world");
    start_and_wait_for_audio(&events, || {
        ctrl.start_dictation().unwrap();
    });
    let res = ctrl.stop_dictation().unwrap();
    assert_eq!(
        res.entry.as_ref().map(|e| e.text.as_str()),
        Some("Cleaned with DB style and rule.")
    );

    let calls = events.events();
    let stages: Vec<_> = calls
        .iter()
        .filter(|(n, _)| n == "overlay:state")
        .map(|(_, p)| {
            p["processingStage"]
                .as_str()
                .or(p["state"].as_str())
                .unwrap()
        })
        .collect();
    assert_eq!(
        &stages[..4],
        &["Recording", "processing", "transcribing", "CleaningUp"]
    );
    assert_eq!(stages.last(), Some(&"Hidden"));
    let recorded = mock_llm.recorded_requests();
    assert_eq!(recorded.len(), 1);
    let sys_prompt = recorded[0]
        .messages
        .first()
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(
        sys_prompt.contains("Use crisp bullets for Slack."),
        "built-in LLM cleanup must include matched DB app_styles instruction; got: {sys_prompt}"
    );
    assert!(
        sys_prompt.contains("Always expand API abbreviations."),
        "built-in LLM cleanup must include enabled DB cleanup_rules instruction; got: {sys_prompt}"
    );
}

// ---------------------------------------------------------------------------
// 3. Real TLS SAS approval + ManualRecordSync + LoopbackMcpListener + startup restore
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_tls_sas_approval_manual_record_sync_and_loopback_mcp_work() {
    let harness = make_harness(vec![], true);
    let ctrl = Arc::new(harness.controller);
    ctrl.servers().set_port_overrides(ServerPortOverrides {
        history_api_port: Some(0),
        mcp_port: Some(0),
        remote_host_port: Some(0),
        meeting_dashboard_port: Some(0),
        invite_port: Some(0),
    });

    let host_status = ctrl
        .set_remote_host_mode(true)
        .await
        .expect("start remote host");
    ctrl.servers().set_remote_host_keep_records(true);
    let addr = format!("127.0.0.1:{}", host_status.host_bind_port);

    // 1. Client initiates REAL TLS SAS pairing -> host receives pending approval & emits event!
    let challenge = ctrl
        .request_remote_pair(addr.clone(), Some("My-Workstation".to_owned()), None, None)
        .await
        .expect("request real TLS SAS pairing");
    assert_eq!(challenge.status, "awaiting_sas");
    assert!(!challenge.sas_code.is_empty());

    // Wait briefly for approval watcher to emit `"remote:pair_approval_request"`.
    let mut host_req_id = None;
    for _ in 0..60 {
        if let Some(pending) = ctrl.get_remote_status().pending_approval {
            host_req_id = Some(pending.request_id);
        }
        if host_req_id.is_some()
            && harness
                .emitter
                .events()
                .iter()
                .any(|(n, _)| n == "remote:pair_approval_request")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let host_req_id = host_req_id.expect("host must see incoming SAS approval request");
    assert!(
        harness
            .emitter
            .events()
            .iter()
            .any(|(n, _)| n == "remote:pair_approval_request"),
        "host approval watcher must emit remote:pair_approval_request"
    );

    // 2. Host approves -> client confirm_remote_pair collects real token & persists full ClientPairing!
    ctrl.respond_remote_pair_approval(&host_req_id, true)
        .expect("approve host SAS");
    let paired_status = ctrl
        .confirm_remote_pair(&challenge.request_id, true)
        .expect("confirm client SAS");
    assert!(
        paired_status
            .paired_host_name
            .as_deref()
            .is_some_and(|n| !n.trim().is_empty())
    );
    let settings_val = serde_json::to_value(ctrl.core_settings_snapshot()).unwrap();
    let loaded = ow_remote::pairing::load_client_pairing(&settings_val)
        .expect("persisted settings must round-trip via load_client_pairing on startup");
    assert_eq!(
        Some(loaded.host_name.as_str()),
        paired_status.paired_host_name.as_deref()
    );
    assert_eq!(loaded.port, host_status.host_bind_port);

    // 3. Transfer dictation over real TLS ManualRecordSync, delete locally, and bring back!
    let saved = ctrl
        .save_scratchpad_entry("Sync Note".to_owned(), "Synced over real TLS".to_owned())
        .expect("save dictation");
    let tx = ctrl
        .transfer_remote_records(vec![saved.id.clone()], "dictation", false)
        .expect("transfer over TLS");
    assert_eq!(tx.transferred, 1);
    assert!(ctrl.delete_history_entry(&saved.id).unwrap());
    assert!(ctrl.get_history_entry(&saved.id).unwrap().is_none());

    let brought = ctrl
        .bring_back_remote_dictations()
        .expect("bring back over TLS");
    assert_eq!(brought.returned, 1);
    let restored = ctrl
        .get_history_entry(&saved.id)
        .unwrap()
        .expect("brought-back dictation restored into SQLite");
    assert_eq!(restored.text, "Synced over real TLS");

    // 4. Grant custom duration (5 min) + verify real LoopbackMcpListener starts/rotates token/stops!
    let with_hist = ctrl
        .grant_remote_session("history", None, Some(5))
        .expect("grant 5 min history");
    assert!(with_hist.history_grant.active);
    let peer_items = ctrl.list_peer_history(Some(10)).unwrap();
    assert_eq!(peer_items[0].model_id, "scratchpad"); // real item["model"], never hardcoded "remote"

    let listener = openwhisper_app_lib::servers::LoopbackMcpListener::new(
        ctrl.database().clone(),
        ctrl.event_bus().clone(),
        0,
    );
    assert!(listener.local_token().is_none());
    listener.start();
    let tok1 = listener.local_token().expect("rotated token after start");
    let st = listener.status();
    assert_eq!(st.get("state").and_then(Value::as_str), Some("running"));
    assert!(st.get("port").and_then(Value::as_u64).unwrap_or(0) > 0);
    listener.stop();
    assert!(listener.local_token().is_none());
    assert_eq!(
        listener.status().get("state").and_then(Value::as_str),
        Some("stopped")
    );
    assert!(!tok1.is_empty());

    let _ = ctrl.set_remote_host_mode(false).await;
    let _ = ctrl.shutdown();
}

// ---------------------------------------------------------------------------
// 4. Live Meeting runtime: busy gates, mic/loopback levels, status field, OpenAI speaker pass, Q&A
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_meeting_busy_gates_levels_status_openai_speakers_and_qa() {
    let temp = TempDir::new().expect("temp dir");
    let paths = make_test_paths(temp.path());
    let audio = Arc::new(FakeAudioBackend::scripted(FakeAudioSource::Sine {
        freq_hz: 440.0,
        amplitude: 0.35,
        duration_ms: 400,
        sample_rate: 16_000,
        channels: 1,
    }));
    audio.set_scripted_pacing(320, Duration::from_millis(2));
    let speech = Arc::new(FakeSpeechBackend::ready());
    let meeting_audio = Arc::new(FakeMeetingAudioPort::new());
    let emitter = Arc::new(RecordingEventEmitter::new());
    let consent_gate = Arc::new(ScriptedConsentGate::with_insights_sequence(vec![
        ConsentDecision::Approved,
        ConsentDecision::Approved,
    ]));
    consent_gate.push_speaker_decision(ConsentDecision::Approved);

    let ctrl = AppController::new_with_fakes(AppControllerDeps {
        paths: paths.clone(),
        settings: AppSettings::default(),
        database: Database::in_memory().unwrap(),
        audio_backend: audio,
        playback_backend: Arc::new(FakePlaybackBackend::new()),
        speech_backend: speech.clone(),
        llm_client: Some(Arc::new(MockLlmClient::new())),
        clipboard: Arc::new(FakeClipboard::new()),
        synthetic_keys: Arc::new(FakeSyntheticKeys::new()),
        focus_context: Arc::new(FakeFocusContext::new(None)),
        credential_store: Arc::new(MemoryCredentialStore::new()),
        hotkey_backend: Arc::new(FakeHotkeyBackend::new(Vocabulary::Windows)),
        meeting_audio_port: meeting_audio.clone(),
        meeting_consent_gate: consent_gate,
        desktop_consent_gate: None,
        action_secrets: None,
        action_links: None,
        action_clipboard: None,
        action_agents: None,
        action_consent: None,
        component_store: ComponentStore::new(&paths.runtimes_dir, ComponentLeases::new()),
        single_instance_guard: None,
        bootstrap_report: Default::default(),
        event_emitter: emitter.clone(),
        persist_settings: false,
        remote_discovery_targets: Box::new(Vec::new),
    });

    // 1. Busy gate: cannot start meeting while dictation is recording.
    ctrl.start_dictation().expect("start dictation");
    let refused = ctrl
        .start_meeting("Blocked Meeting".to_owned(), false)
        .await;
    assert!(refused.is_err(), "meeting must be refused during dictation");
    ctrl.cancel_dictation().expect("cancel dictation");

    // 2. Start meeting and push real mic + loopback frames -> verify `"audio:level"` with mic & loopback!
    let started = ctrl
        .start_meeting("Architecture Sync".to_owned(), false)
        .await
        .expect("start meeting");
    assert_eq!(started.status, "live");

    meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Me,
        samples_16k: vec![0.25; 1600],
        start_s: 0.0,
        end_s: 0.1,
    });
    meeting_audio.push_frame(AudioFrame {
        channel: AudioChannel::Others,
        samples_16k: vec![0.3; 1600],
        start_s: 0.1,
        end_s: 0.2,
    });
    tokio::time::sleep(Duration::from_millis(80)).await;

    let events = emitter.events();
    assert!(
        events.iter().any(|(n, p)| {
            n == "audio:level" && p.get("source").and_then(Value::as_str) == Some("mic")
        }),
        "live meeting must emit audio:level for mic"
    );
    assert!(
        events.iter().any(|(n, p)| {
            n == "audio:level" && p.get("source").and_then(Value::as_str) == Some("loopback")
        }),
        "live meeting must emit audio:level for loopback"
    );

    // 3. Pause/resume transitions status cleanly & every `meeting:updated` carries `status`.
    let paused = ctrl.pause_meeting(&started.id).unwrap().unwrap();
    assert_eq!(paused.status, "paused");
    let resumed = ctrl.resume_meeting(&started.id).unwrap().unwrap();
    assert_eq!(resumed.status, "live");

    // Seed a segment and stop meeting cleanly.
    ctrl.meetings_repo()
        .add_segment(ow_db::NewMeetingSegment {
            id: None,
            meeting_id: started.id.clone(),
            seq: 1,
            channel: Some("loopback".to_owned()),
            speaker_id: None,
            speaker_label: Some("Others".to_owned()),
            speaker_pinned: false,
            start_ms: 0,
            end_ms: 4000,
            text: "We shipped the v2 backend yesterday.".to_owned(),
            confidence: Some(0.95),
        })
        .unwrap();
    let ended = ctrl.stop_meeting(&started.id).await.unwrap().unwrap();
    assert_eq!(ended.status, "completed");

    // 4. Real OpenAI speaker pass executes `run_explicit_openai_speaker_pass` via uploader!
    let meeting_row = ctrl.meetings_repo().get(&started.id).unwrap().unwrap();
    let spool_dir = meeting_row
        .spool_dir
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ctrl.paths().meetings_dir.join(&started.id));
    fs::create_dir_all(&spool_dir).unwrap();
    write_test_wav(&spool_dir.join("session_loopback.wav"), 300);

    let uploader = Arc::new(FakeOpenAiSpeakerUploader::new());
    ctrl.set_openai_speaker_uploader(Some(uploader.clone()));
    let speaker_res = ctrl
        .rerun_meeting_step(&started.id, "openai_speakers")
        .await
        .expect("rerun openai_speakers");
    assert!(
        speaker_res.ok,
        "openai_speakers pass failed: {}",
        speaker_res.message
    );
    assert_eq!(
        uploader.calls.load(Ordering::SeqCst),
        1,
        "OpenAiSpeakerUploader must actually be invoked"
    );

    let reopened = ctrl.get_meeting_detail(&started.id).unwrap().unwrap();
    assert!(
        reopened
            .segments
            .iter()
            .any(|s| s.text.contains("v2 backend") && s.speaker == "Speaker A"),
        "{:?}",
        reopened.segments
    );
    assert!(
        reopened
            .finalization
            .unwrap()
            .steps
            .iter()
            .any(|s| s.key == "speaker_id" && s.status == "done")
    );
    assert!(
        ctrl.meetings_repo()
            .list_segments(&started.id)
            .unwrap()
            .iter()
            .any(|s| s.speaker_label.as_deref() == Some("Speaker A") && s.speaker_id.is_some())
    );

    // 5. Q&A via MeetingRecallService returns cited excerpts.
    let qa = ctrl
        .ask_meeting_question(&started.id, "What shipped yesterday?".to_owned())
        .await
        .expect("ask_meeting_question");
    assert!(!qa.citations.is_empty());
    assert!(qa.answer.contains("v2 backend"));

    // Verify EVERY `meeting:updated` event includes a non-empty `status` string.
    for (name, payload) in emitter.events() {
        if name == "meeting:updated" {
            assert!(
                payload
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                "meeting:updated missing required `status` field: {payload}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Real Updater E2E: `prepare_transaction` + helper launch + `--update-health`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn updater_prepare_transaction_helper_launch_and_update_health_work() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // Build a valid zip archive with `.openwhisper-update.json` matching `ow_platform::updater`.
    let app_payload = b"new-app-binary-bytes";
    let upd_payload = b"new-updater-binary-bytes";
    let app_sha = sha256_bytes_hex(app_payload);
    let upd_sha = sha256_bytes_hex(upd_payload);
    let manifest = json!({
        "schema_version": 1,
        "product": ow_core::AppIdentity::openwhisper().product,
        "app_id": DEFAULT_APP_ID,
        "version": "9.9.9",
        "minimum_updater_version": "0.1.0",
        "architecture": ow_platform::updater::DEFAULT_ARCHITECTURE,
        "files": {
            ow_platform::updater::APP_EXE_NAME: {
                "size": app_payload.len(),
                "sha256": app_sha
            },
            ow_platform::updater::UPDATER_EXE_NAME: {
                "size": upd_payload.len(),
                "sha256": upd_sha
            }
        }
    });
    let manifest_bytes = manifest.to_string().into_bytes();
    let zip_bytes = build_stored_zip(&[
        (ow_platform::updater::MANIFEST_FILE_NAME, &manifest_bytes),
        (ow_platform::updater::APP_EXE_NAME, app_payload),
        (ow_platform::updater::UPDATER_EXE_NAME, upd_payload),
    ]);
    let archive_sha = sha256_bytes_hex(&zip_bytes);
    let zip_arc = Arc::new(zip_bytes);

    let router = Router::new().route(
        "/OpenWhisper-9.9.9.zip",
        get({
            let data = Arc::clone(&zip_arc);
            move || {
                let d = Arc::clone(&data);
                async move { (*d).clone() }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let launched = Arc::new(tokio::sync::Notify::new());
    let helper_ready = Arc::clone(&launched);
    ctrl.set_updater_helper_launcher(Some(Arc::new(move |paths, journal| {
        assert_eq!(journal.app_id, DEFAULT_APP_ID);
        assert_eq!(journal.new_version, "9.9.9");
        assert!(
            paths
                .candidate_dir
                .join(ow_platform::updater::APP_EXE_NAME)
                .is_file()
        );
        assert!(
            paths
                .candidate_dir
                .join(ow_platform::updater::UPDATER_EXE_NAME)
                .is_file()
        );
        assert!(paths.journal_file.is_file());
        helper_ready.notify_one();
        Ok("Helper launched in test".to_owned())
    })));

    ctrl.set_walkthrough_review_dirty(true);
    let refused = ctrl.download_and_apply_update(
        format!("http://{addr}/OpenWhisper-9.9.9.zip"),
        archive_sha.clone(),
        "9.9.9".to_owned(),
    );
    assert!(!refused.started && refused.message.contains("save your edits"));
    assert!(ctrl.app_update_progress().is_none());
    ctrl.set_walkthrough_review_dirty(false);
    let res = ctrl.download_and_apply_update(
        format!("http://{addr}/OpenWhisper-9.9.9.zip"),
        archive_sha,
        "9.9.9".to_owned(),
    );
    assert!(res.started);

    // The worker downloads and stages the archive before calling the helper.
    // Wait for that callback even when a parallel build slows down disk I/O.
    if tokio::time::timeout(Duration::from_secs(15), launched.notified())
        .await
        .is_err()
    {
        let progress = harness
            .emitter
            .events()
            .into_iter()
            .rev()
            .find(|(name, _)| name == "download:progress");
        panic!("Update helper did not launch. Last progress event {progress:?}");
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ctrl
            .app_update_progress()
            .is_some_and(|p| p.status == "applying")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("helper handoff never appeared in the update dialog");
    let attempt = res.transaction_id.unwrap();
    assert_eq!(ctrl.app_update_progress().unwrap().transaction_id, attempt);
    assert!(!ctrl.cancel_app_update(&attempt));
    let events = harness.emitter.events();
    let stages: Vec<_> = events
        .iter()
        .filter(|(name, payload)| {
            name == "download:progress" && payload["transactionId"] == attempt
        })
        .filter_map(|(_, payload)| payload["status"].as_str())
        .collect();
    for stage in ["downloading", "verifying", "preparing", "handoff"] {
        assert!(stages.contains(&stage), "{stage}: {stages:?}");
    }
    srv_handle.abort();

    // Verify `--update-health` Form 1 (`OsTransactionHooks`: `--update-health <tok> --update-health-file <ack>`)
    let health_temp = TempDir::new().unwrap();
    let health_paths = make_test_paths(health_temp.path());
    let ack_file = health_temp.path().join("health.ack");
    let code1 = maybe_run_update_health(
        &[
            "openwhisper".to_owned(),
            "--update-health".to_owned(),
            "tok-0123456789abcdef".to_owned(),
            "--update-health-file".to_owned(),
            ack_file.display().to_string(),
        ],
        Some(health_paths.clone()),
        Some(health_temp.path().to_path_buf()),
        Some("9.9.9"),
    );
    assert_eq!(code1, Some(0));
    assert_eq!(
        fs::read_to_string(&ack_file).unwrap(),
        "tok-0123456789abcdef"
    );

    // Verify `--update-health` Form 2 (`HealthRequest`: `--transaction-id <id> --health-token <tok>`)
    let ctx = JournalContext {
        data_root: health_paths.data_dir.clone(),
        install_dir: health_temp.path().to_path_buf(),
        app_id: DEFAULT_APP_ID.to_owned(),
    };
    let tx_id = "tx-health-e2e-0001";
    let token = "0123456789abcdef0123456789abcdef";
    let journal = UpdateJournal {
        transaction_id: tx_id.to_owned(),
        state: TransactionState::NewActive,
        app_id: DEFAULT_APP_ID.to_owned(),
        old_version: "0.1.0".to_owned(),
        new_version: "9.9.9".to_owned(),
        install_dir: health_temp.path().to_path_buf(),
        data_root: health_paths.data_dir.clone(),
        archive_path: None,
        health_token: token.to_owned(),
        parent_pid: std::process::id(),
        preserved_uninstallers: Vec::new(),
        cleanup_rollback: true,
        identity: None,
    };
    save_journal(&ctx, &journal).unwrap();
    let code2 = maybe_run_update_health(
        &[
            "openwhisper".to_owned(),
            "--update-health".to_owned(),
            "--transaction-id".to_owned(),
            tx_id.to_owned(),
            "--health-token".to_owned(),
            token.to_owned(),
        ],
        Some(health_paths),
        Some(health_temp.path().to_path_buf()),
        Some("9.9.9"),
    );
    assert_eq!(code2, Some(0));
}

// ---------------------------------------------------------------------------
// 6. Settings allowlist, 11 overlay looks + overlayLabelParts, persisted annotations & meta
// ---------------------------------------------------------------------------

#[test]
fn settings_allowlist_overlay_looks_annotations_and_personalize_meta_work() {
    let harness = make_harness(vec![], true);
    let ctrl = &harness.controller;

    // 1. Disallowed raw setting keys must be rejected by `apply_raw_settings_changes`.
    let mut bad = BTreeMap::new();
    bad.insert("developer_mode".to_owned(), json!(true));
    assert!(
        ctrl.apply_raw_settings_changes(&bad).is_err(),
        "disallowed setting key must be refused"
    );

    let mut good = BTreeMap::new();
    good.insert("auto_paste".to_owned(), json!(false));
    good.insert("ui_font_scale".to_owned(), json!(115));
    assert!(ctrl.apply_raw_settings_changes(&good).is_err());
    ctrl.update_settings(UiAppSettingsPatch {
        mcp_allow_write_tools: Some(true),
        ..Default::default()
    })
    .unwrap();
    let grants = |map| {
        ctrl.patch_core_settings(json!({"mcp_writable_settings": map}).as_object().unwrap())
            .unwrap()
    };
    grants(json!({"auto_paste": true}));
    assert!(ctrl.apply_raw_settings_changes(&good).is_err());
    assert!(ctrl.core_settings_snapshot().paste.auto_paste);
    grants(json!({"ui_font_scale": true}));
    let (_, updated_core) = ctrl
        .apply_raw_settings_changes(&good)
        .expect("allowlisted keys succeed");
    assert!(!updated_core.paste.auto_paste);
    assert_eq!(updated_core.appearance.ui_font_scale, 115);
    grants(json!({"ui_font_scale": false}));
    assert!(ctrl.apply_raw_settings_changes(&good).is_err());

    // 2. All 11 RecordingOverlayLook variants + overlayLabelParts round-trip losslessly.
    let all_looks = [
        ("ribbon", RecordingOverlayLook::Ribbon),
        ("bars", RecordingOverlayLook::Bars),
        ("wave", RecordingOverlayLook::Wave),
        ("aurora", RecordingOverlayLook::Aurora),
        ("pulse", RecordingOverlayLook::Pulse),
        ("dots", RecordingOverlayLook::Dots),
        ("bait_ball", RecordingOverlayLook::Baitball),
        ("real_fish", RecordingOverlayLook::Fish),
        ("glow", RecordingOverlayLook::Glow),
        ("fizz", RecordingOverlayLook::Fizz),
        ("classic", RecordingOverlayLook::Legacy),
    ];
    for (ui_name, expected_core) in all_looks {
        let ui = ctrl
            .update_settings(UiAppSettingsPatch {
                overlay_look: Some(ui_name.to_owned()),
                overlay_label_parts: Some(UiOverlayLabelParts {
                    dot: true,
                    status: false,
                    timer: true,
                }),
                ..Default::default()
            })
            .expect("update overlay look");
        assert_eq!(ui.overlay_look, ui_name);
        assert!(
            ui.overlay_show_labels,
            "dot and timer work independently of status text"
        );
        assert_eq!(
            ctrl.core_settings_snapshot()
                .appearance
                .recording_overlay_look,
            expected_core
        );
        assert_eq!(
            ui.overlay_label_parts,
            Some(UiOverlayLabelParts {
                dot: true,
                status: false,
                timer: true,
            })
        );
    }

    let hidden = ctrl
        .update_settings(UiAppSettingsPatch {
            overlay_look: Some("hidden".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hidden.overlay_look, "hidden");
    assert_eq!(hidden.overlay_visible_look, "classic");
    assert_eq!(ctrl.get_settings().overlay_visible_look, "classic");

    // 3. History annotations persist and are returned by `get_history_entry` & `query_history`.
    let entry = ctrl
        .save_scratchpad_entry("Note".to_owned(), "Body text".to_owned())
        .unwrap();
    ctrl.annotate_history_entry(
        &entry.id,
        None,
        Some("Important annotation".to_owned()),
        None,
    )
    .unwrap();
    let fetched = ctrl.get_history_entry(&entry.id).unwrap().unwrap();
    assert_eq!(fetched.annotations.as_deref(), Some("Important annotation"));
    let listed = ctrl.query_history(Default::default()).unwrap();
    assert_eq!(
        listed[0].annotations.as_deref(),
        Some("Important annotation")
    );

    // 4. Personalize UI metadata (`app_style_labels` + `cleanup_rule_sources`) persists to disk.
    ctrl.upsert_app_style(UiAppStyleRuleInput {
        id: None,
        app_name: "Linear".to_owned(),
        category: "Code".to_owned(),
        tone: "Concise".to_owned(),
        custom_instruction: "Short bullets".to_owned(),
        enabled: true,
    })
    .unwrap();
    ctrl.upsert_cleanup_rule(UiCleanupRuleInput {
        id: None,
        name: "Learned rule".to_owned(),
        instruction: "Fix casing".to_owned(),
        source: "learned".to_owned(),
        enabled: true,
    })
    .unwrap();
    assert!(
        ctrl.paths()
            .data_dir
            .join("personalize_ui_meta.json")
            .is_file(),
        "personalize_ui_meta.json must be written to disk"
    );
}

// ---------------------------------------------------------------------------
// 7. HotkeyRuntime dispatch via FakeHotkeyBackend
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hotkey_runtime_dispatch_capture_suspend_enable_disable_and_hands_free_latch() {
    let harness = build_harness(vec![]);
    let ctrl = Arc::new(harness.controller);
    let rt = Arc::clone(ctrl.hotkey_runtime());
    rt.sync_bindings(&ctrl);

    let ev = |action: &str, kind: HotkeyEventKind, ts: f64| HotkeyEvent {
        binding_id: action.to_owned(),
        action: action.to_owned(),
        kind,
        timestamp_secs: ts,
    };

    // 1. Capture suspension suppresses all events.
    rt.set_capture_suspended(true);
    rt.handle_event(
        &ctrl,
        ev(BINDING_RECORD_TOGGLE, HotkeyEventKind::Triggered, 1.0),
    )
    .await;
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);
    rt.set_capture_suspended(false);

    // 2. Toggle start + cancel hotkey.
    rt.handle_event(
        &ctrl,
        ev(BINDING_RECORD_TOGGLE, HotkeyEventKind::Triggered, 2.0),
    )
    .await;
    assert_eq!(ctrl.get_dictation_state(), DictationState::Recording);
    rt.handle_event(&ctrl, ev(BINDING_CANCEL, HotkeyEventKind::Triggered, 3.0))
        .await;
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);

    // 3. `enable_disable` pauses hotkeys and re-enables them.
    rt.handle_event(
        &ctrl,
        ev(BINDING_ENABLE_DISABLE, HotkeyEventKind::Triggered, 4.0),
    )
    .await;
    assert!(rt.is_hotkeys_disabled());
    rt.handle_event(
        &ctrl,
        ev(BINDING_SCRATCHPAD, HotkeyEventKind::Triggered, 5.0),
    )
    .await;
    assert!(
        !harness.emitter.events().iter().any(|(n, p)| {
            n == "openwhisper://hotkey-action"
                && p.get("action").and_then(Value::as_str) == Some("scratchpad")
        }),
        "disabled hotkeys must suppress scratchpad action"
    );
    rt.handle_event(
        &ctrl,
        ev(BINDING_ENABLE_DISABLE, HotkeyEventKind::Triggered, 6.0),
    )
    .await;
    assert!(!rt.is_hotkeys_disabled());
    for state in ["MomentDisabled", "MomentEnabled"] {
        assert!(
            harness
                .emitter
                .events()
                .iter()
                .any(|(n, p)| n == "overlay:state" && p["state"] == state)
        );
    }

    // 4. The language shortcut changes the final pass even during capture.
    let initial = ctrl
        .update_settings(UiAppSettingsPatch {
            add_dictation_language: Some("ru".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(initial.dictation_languages, ["en", "ru"]);
    assert_eq!(initial.language, "en");
    let generation = harness.speech.runtime_info().generation;
    push_speech_text(&harness.speech, "Language switch");
    start_and_wait_for_audio(&harness.emitter, || {
        ctrl.start_dictation().unwrap();
    });
    rt.handle_event(
        &ctrl,
        ev(BINDING_CYCLE_LANGUAGE, HotkeyEventKind::Triggered, 7.0),
    )
    .await;
    assert!(
        harness.emitter.events().iter().any(|(n, p)| {
            n == "openwhisper://hotkey-action"
                && p.get("action").and_then(Value::as_str) == Some("cycle_language")
        }),
        "cycle_language hotkey must emit hotkey-action"
    );

    assert_eq!(ctrl.get_settings().language, "ru");
    assert_eq!(
        ctrl.core_settings_snapshot().speech.local_asr_language,
        "en"
    );
    assert_eq!(harness.speech.runtime_info().generation, generation);
    ctrl.stop_dictation().unwrap();
    assert_eq!(harness.speech.last_language().as_deref(), Some("ru"));
    assert_eq!(ctrl.cycle_dictation_language(), "en");
    assert!(
        harness
            .emitter
            .events()
            .iter()
            .any(|(n, p)| n == "overlay:state"
                && p["state"] == "MomentLanguage"
                && p["languageCode"] == "en"
                && p["languageName"] == "English")
    );
    let removed = ctrl
        .update_settings(UiAppSettingsPatch {
            dictation_languages: Some(vec!["en".into()]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(removed.active_language, "en");
    assert_eq!(ctrl.cycle_dictation_language(), "en");
    // 5. `hands_free_latch` reads live settings (PushHold + DoubleTapped).
    ctrl.update_settings(UiAppSettingsPatch {
        record_mode: Some("hold".to_owned()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        ctrl.core_settings_snapshot().audio.recording_trigger_mode,
        RecordingTriggerMode::PushHold
    );
    rt.handle_event(
        &ctrl,
        ev(BINDING_RECORD_TOGGLE, HotkeyEventKind::DoubleTapped, 8.0),
    )
    .await;
    assert!(
        harness.emitter.events().iter().any(|(n, p)| {
            n == "overlay:state" && p.get("handsFree").and_then(Value::as_bool) == Some(true)
        }),
        "DoubleTapped with recording_hands_free_latch=true must latch hands-free overlay"
    );
    let _ = ctrl.cancel_dictation();
}

// ---------------------------------------------------------------------------
// 8. Single-instance wake IPC (`a01-single-instance-every-platform`)
// ---------------------------------------------------------------------------

#[test]
fn single_instance_secondary_launch_wakes_primary_instance() {
    let temp = TempDir::new().expect("temp dir");
    let paths = make_test_paths(temp.path());
    let lock_dir = temp.path().join("locks");
    fs::create_dir_all(&lock_dir).unwrap();

    let opts = || BootstrapOptions {
        paths_override: Some(paths.clone()),
        acquire_single_instance: true,
        single_instance_options: SingleInstanceOptions {
            lock_dir: Some(lock_dir.clone()),
            ..SingleInstanceOptions::default()
        },
        in_memory_db: true,
        ..BootstrapOptions::default()
    };

    let ctx1 = run_bootstrap(opts()).expect("primary bootstrap succeeds");
    let guard = ctx1.single_instance_guard.expect("single_instance_guard");
    let (wake, woken) = std::sync::mpsc::channel();
    let _wake_srv = guard
        .start_wake_server(move |cmd| {
            if cmd == "WAKE" {
                let _ = wake.send(());
            }
        })
        .expect("start wake server");

    // Secondary launch fails with AlreadyRunning AND wakes primary!
    match run_bootstrap(opts()) {
        Err(BootstrapError::AlreadyRunning(_)) => {}
        Err(other) => panic!("expected AlreadyRunning, got {other}"),
        Ok(_) => panic!("secondary launch must be rejected"),
    }

    woken
        .recv_timeout(Duration::from_secs(5))
        .expect("secondary launch must deliver WAKE signal to primary instance");
}

// ---------------------------------------------------------------------------
// 9. Walkthrough busy gates/status/compact disk meta & Upload queue hardening
// ---------------------------------------------------------------------------

#[test]
fn walkthrough_gates_pause_compact_meta_and_upload_queue_work() {
    let harness = build_harness(vec![]);
    let ctrl = &harness.controller;

    // 1. Walkthrough refused during active dictation.
    ctrl.start_dictation().unwrap();
    assert!(ctrl.start_walkthrough("Blocked".to_owned()).is_err());
    ctrl.cancel_dictation().unwrap();

    // 2. Start -> capture -> pause -> resume -> check compact meta on disk.
    let wt = ctrl
        .start_walkthrough("Compact Meta Guide".to_owned())
        .unwrap();
    let with_shot = ctrl.capture_walkthrough_shot(&wt.id, None).unwrap();
    assert_eq!(with_shot.shots.len(), 1);
    assert!(with_shot.shots[0].image_data_url.is_some());

    let meta_json = fs::read_to_string(
        ctrl.paths()
            .walkthroughs_dir
            .join(&wt.id)
            .join("walkthrough_meta.json"),
    )
    .expect("walkthrough_meta.json on disk");
    assert!(
        !meta_json.contains("data:image/png;base64,"),
        "walkthrough_meta.json must strip giant base64 imageDataUrl when PNG exists on disk"
    );

    // Simulate a reopened manifest, where only the file path is present.
    let mut compact = with_shot.shots.clone();
    compact[0].image_data_url = None;
    ctrl.update_walkthrough(&wt.id, serde_json::json!({"shots": compact}))
        .unwrap();
    let preview = ctrl.walkthrough_preview(&wt.id, None).unwrap();
    assert_eq!(preview.image_data_url, with_shot.shots[0].image_data_url);
    assert!(ctrl.walkthrough_preview(&wt.id, Some("missing")).is_none());
    let paused = ctrl.pause_walkthrough(&wt.id, true).unwrap().unwrap();
    assert_eq!(paused.status, "paused");
    let resumed = ctrl.pause_walkthrough(&wt.id, false).unwrap().unwrap();
    assert_eq!(resumed.status, "capturing");
    let _ = ctrl.cancel_walkthrough(&wt.id).unwrap();

    // 3. Upload queue: missing file_path fails immediately (never stuck queued).
    let no_path_jobs = ctrl
        .enqueue_upload_files(
            vec![UiUploadFileInput {
                request_id: None,
                file_name: "ghost.mp3".to_owned(),
                file_size_bytes: 1234,
                file_path: None,
            }],
            "parakeet-v3".to_owned(),
        )
        .unwrap();
    assert_eq!(no_path_jobs[0].status, "failed");
    assert!(no_path_jobs[0].error.is_some());

    // 4. Upload queue: real WAV applies dictionary replacement, saves history, and records stats!
    ctrl.upsert_dictionary_entry(UiDictionaryEntryInput {
        id: None,
        phrase: "openwisper".to_owned(),
        replacement: "OpenWhisper".to_owned(),
        case_sensitive: false,
        notes: None,
    })
    .unwrap();
    let wav_path = harness._temp.path().join("upload_sample.wav");
    write_test_wav(&wav_path, 350);
    push_speech_text(&harness.speech, "hello openwisper upload");

    let stats_before = ctrl.get_stats_summary().unwrap();
    let jobs = ctrl
        .enqueue_upload_files(
            vec![UiUploadFileInput {
                request_id: None,
                file_name: "upload_sample.wav".to_owned(),
                file_size_bytes: 12_000,
                file_path: Some(wav_path.display().to_string()),
            }],
            "parakeet-v3".to_owned(),
        )
        .unwrap();
    assert_eq!(jobs[0].status, "completed");
    assert_eq!(
        jobs[0].transcript.as_deref(),
        Some("hello RustyWhisper upload")
    );
    let stats_after = ctrl.get_stats_summary().unwrap();
    assert!(
        stats_after.total_words > stats_before.total_words,
        "completed upload must record stats"
    );
}

#[tokio::test]
async fn screenshot_shortcut_is_standalone_unless_walkthrough_is_recording() {
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let rt = Arc::clone(ctrl.hotkey_runtime());
    rt.sync_bindings(&ctrl);
    let ev = |action: &str, ts: f64| HotkeyEvent {
        binding_id: action.to_owned(),
        action: action.to_owned(),
        kind: HotkeyEventKind::Triggered,
        timestamp_secs: ts,
    };
    async fn until(ready: impl Fn() -> bool) {
        for _ in 0..250 {
            if ready() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("Walkthrough shortcut did not complete");
    }
    rt.handle_event(&ctrl, ev("screenshot", 1.)).await;
    until(|| {
        h.emitter
            .events()
            .iter()
            .any(|(name, _)| name == "snap:requested")
    })
    .await;
    assert!(
        ctrl.standalone_snapshot(None)
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert!(ctrl.list_walkthroughs().is_empty());
    rt.handle_event(&ctrl, ev("walkthrough", 2.)).await;
    until(|| {
        h.emitter
            .events()
            .iter()
            .any(|(name, _)| name == "walkthrough:panel")
    })
    .await;
    let id = ctrl.list_walkthroughs()[0].id.clone();
    rt.handle_event(&ctrl, ev("screenshot", 3.)).await;
    until(|| {
        h.emitter.events().iter().any(|(name, payload)| {
            name == "snap:requested"
                && payload["walkthroughId"] == id
                && payload["mode"] == "region"
                && payload["source"] == "shortcut"
        })
    })
    .await;
    assert_eq!(ctrl.get_walkthrough_detail(&id).unwrap().shot_count, 0);
    let frame = ctrl.standalone_snapshot(None).unwrap();
    assert!(ctrl.keep_snap(&id, "invalid").is_err());
    ctrl.keep_snap(&id, &frame).unwrap();
    use ow_core::WalkthroughSnapMode;
    use ow_walkthrough::snap_session::Source;
    ctrl.request_snap(Source::Panel, Some(&id), Some(WalkthroughSnapMode::Window))
        .unwrap();
    assert_eq!(
        ctrl.core_settings_snapshot()
            .walkthroughs
            .walkthrough_snap_mode,
        WalkthroughSnapMode::Window
    );
    ctrl.take_screenshot().unwrap();
    assert!(
        h.emitter
            .events()
            .iter()
            .any(|(name, payload)| name == "snap:requested"
                && payload["walkthroughId"] == id
                && payload["mode"] == "window"
                && payload["source"] == "shortcut")
    );
    assert!(
        ctrl.request_snap(
            Source::Panel,
            Some("obsolete"),
            Some(WalkthroughSnapMode::Screen)
        )
        .is_err()
    );
    let dimensions = |thumbnail| {
        let shot = ctrl
            .walkthrough_preview_for_display(&id, None, thumbnail)
            .unwrap();
        let bytes =
            openwhisper_app_lib::adapters::decode_base64(&shot.image_data_url.unwrap()).unwrap();
        let frame = ow_walkthrough::RgbaImage::from_png_bytes(&bytes).unwrap();
        (frame.width, frame.height)
    };
    assert_eq!(dimensions(true), (540, 304));
    assert_eq!(dimensions(false), (1920, 1080));
    ctrl.pause_walkthrough(&id, true).unwrap();
    rt.handle_event(&ctrl, ev("walkthrough", 4.)).await;
    until(|| ctrl.get_walkthrough_detail(&id).unwrap().status == "ready").await;
    assert_eq!(dimensions(false), (1920, 1080));
    assert_eq!(dimensions(true), (540, 304));
    assert_eq!(ctrl.list_walkthroughs().len(), 1);
}

#[test]
fn imported_shortcut_conflicts_disable_all_dynamic_owners_and_preserve_cancel() {
    use ow_platform::hotkeys::{HotkeyBackend, RawInputEvent};

    let mut settings = AppSettings::default();
    settings.hotkeys.hotkeys = Some(BTreeMap::from([("cancel".into(), "kp -".into())]));
    settings.ai.transcript_cleanup_profiles = Some(json!([
        {"id":"num", "name":"Num", "instructions":"Write notes", "hotkey":"Num -"},
        {"id":"ticket", "name":"Ticket", "instructions":"Write a ticket", "hotkey":"F14"},
        {"id":"reply", "name":"Reply", "instructions":"Write a reply", "hotkey":"F15"},
        {"id":"free", "name":"Free", "instructions":"Write a list", "hotkey":"F16"}
    ]));
    settings.ai.text_transforms = Some(vec![
        json!({"id":"shorten", "name":"Shorten", "instruction":"Shorten", "hotkey":"f14"}),
        json!({"id":"fix", "name":"Fix", "instruction":"Fix", "hotkey":"Ctrl+Shift+K"}),
    ]);
    settings.automation.actions = vec![
        json!({"id":"copy", "name":"Copy", "kind":"clipboard", "hotkey":"Shift+Control+K"}),
        json!({"id":"off", "name":"Off", "kind":"clipboard", "hotkey":"f15", "enabled":false}),
    ];
    let (audio, _) = FakeAudioBackend::manual(16_000, 1);
    let h = common::with_initial_settings(
        TempDir::new().unwrap(),
        vec![],
        false,
        audio,
        None,
        settings,
    );
    let fake = &h.hotkeys;
    fake.install(Arc::new(|_| {})).unwrap();
    let ctrl = &h.controller;
    let rt = ctrl.hotkey_runtime();
    rt.sync_bindings(ctrl);
    let press = |key: &str, timestamp_secs: f64| {
        let send = |pressed| {
            fake.inject_event(RawInputEvent::Key {
                key: key.into(),
                pressed,
                injected: false,
                extra_info: 0,
                timestamp_secs,
            })
        };
        let result = send(true);
        send(false);
        result
    };
    assert_eq!(press("kp -", 1.).events[0].action, BINDING_CANCEL);
    assert!(!press("f14", 2.).swallow);
    assert!(!press("f15", 3.).swallow);
    assert_eq!(press("f16", 4.).events[0].action, "cleanup_profile:free");
    ctrl.start_profile_dictation("num").unwrap();
    assert!(ctrl.recording_profile().unwrap().hotkey.is_empty());
    ctrl.cancel_dictation().unwrap();
    ctrl.start_profile_dictation("ticket").unwrap();
    assert!(ctrl.recording_profile().unwrap().hotkey.is_empty());
    // Also check registrations hidden behind an earlier match.
    for id in [
        "cleanup_profile:num",
        "cleanup_profile:ticket",
        "cleanup_profile:reply",
        "text_transform:shorten",
        "text_transform:fix",
        "action:copy",
        "action:off",
    ] {
        assert!(
            !fake.unregister_binding(id).unwrap(),
            "unexpected registration: {id}"
        );
    }
    ctrl.delete_transform("shorten").unwrap();
    rt.sync_bindings(ctrl);
    assert_eq!(ctrl.recording_profile().unwrap().hotkey, "f14");
    ctrl.cancel_dictation().unwrap();
    assert_eq!(press("f14", 5.).events[0].action, "cleanup_profile:ticket");
    fake.uninstall().unwrap();
}

#[tokio::test]
async fn live_marks_are_temporary_and_yield_to_existing_shortcuts() {
    use ow_platform::hotkeys::{HotkeyBackend, RawInputEvent};
    let harness = build_harness(vec![]);
    let ctrl = Arc::new(harness.controller);
    let rt = ctrl.hotkey_runtime();
    let fake = harness.hotkeys;
    fake.install(Arc::new(|_| {})).unwrap();
    rt.sync_bindings(&ctrl);
    let press = |key: &str, ts: f64| {
        let send = |pressed| {
            fake.inject_event(RawInputEvent::Key {
                key: key.into(),
                pressed,
                injected: false,
                extra_info: 0,
                timestamp_secs: ts,
            })
        };
        let decision = send(true);
        send(false);
        decision
    };
    assert!(!press("f8", 1.).swallow);
    assert_eq!(rt.drawing_shortcuts(&ctrl, Some("ink-1-")), [true, true]);
    let old = press("f8", 2.);
    assert!(old.swallow);
    let old = old.events[0].clone();
    rt.handle_event(&ctrl, old.clone()).await;
    rt.handle_event(&ctrl, press("f9", 3.).events[0].clone())
        .await;
    let marks = || {
        harness
            .emitter
            .events()
            .into_iter()
            .filter(|(n, _)| n == "walkthrough:mark")
            .map(|(_, payload)| payload)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        marks(),
        vec![
            serde_json::json!({"owner":"ink-1-","action":"keep_marks"}),
            serde_json::json!({"owner":"ink-1-","action":"clear"}),
        ]
    );
    rt.drawing_shortcuts(&ctrl, None);
    assert!(!press("f8", 4.).swallow && !press("f9", 5.).swallow);
    rt.drawing_shortcuts(&ctrl, Some("ink-2-"));
    rt.handle_event(&ctrl, old).await;
    assert_eq!(marks().len(), 2);

    ctrl.update_settings(UiAppSettingsPatch {
        screenshot_hotkey: Some("F8".into()),
        ..Default::default()
    })
    .unwrap();
    rt.sync_bindings(&ctrl);
    assert_eq!(rt.drawing_shortcuts(&ctrl, Some("ink-2-")), [false, true]);
    assert_eq!(press("f8", 6.).events[0].action, "screenshot");
    rt.set_capture_suspended(true);
    rt.handle_event(&ctrl, press("f9", 7.).events[0].clone())
        .await;
    assert_eq!(marks().len(), 2);
    rt.set_capture_suspended(false);
    rt.drawing_shortcuts(&ctrl, None);
    assert_eq!(press("f8", 8.).events[0].action, "screenshot");
    assert!(!press("f9", 9.).swallow);
    fake.uninstall().unwrap();
}

#[test]
fn cancel_after_stop_during_agent_cleanup_drops_even_a_late_success() {
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let runner = Arc::new(CapturingAgentRunner {
        cancel_during_pass: Arc::downgrade(&ctrl),
        ..CapturingAgentRunner::new("Do not paste this reply.")
    });
    ctrl.set_installed_agent_runner(Some(runner.clone()));
    ctrl.update_settings(UiAppSettingsPatch {
        auto_paste: Some(true),
        copy_to_clipboard: Some(true),
        cleanup_enabled: Some(true),
        ..Default::default()
    })
    .unwrap();
    assert!(
        ctrl.apply_cleanup_runner(
            "installed-agent".into(),
            "claude-sonnet-4-5".into(),
            Some("claude_code".into()),
            true,
        )
        .unwrap()
        .applied
    );
    h.clipboard.write_text("before").unwrap();
    push_speech_text(&h.speech, "Never expose these canceled words.");
    start_and_wait_for_audio(&h.emitter, || {
        ctrl.start_dictation().unwrap();
    });
    assert!(ctrl.stop_dictation().unwrap().entry.is_none());
    assert_eq!(runner.take_requests().len(), 1);
    assert_eq!(ctrl.get_dictation_state(), DictationState::Idle);
    assert!(ctrl.busy_reasons().is_empty());
    assert!(ctrl.query_history(Default::default()).unwrap().is_empty());
    assert!(ctrl.copy_last_raw_dictation().unwrap().is_none());
    assert!(h.keys.actions().is_empty());
    assert_eq!(h.clipboard.read_text().unwrap().as_deref(), Some("before"));
    let events = h.emitter.events();
    assert_eq!(
        events
            .iter()
            .filter(|(_, p)| p["type"] == "recording.canceled")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|(_, p)| p["type"] == "transcription.failed")
            .count(),
        1
    );
    assert!(!events.iter().any(|(_, p)| p["type"] == "history.saved"));
}
