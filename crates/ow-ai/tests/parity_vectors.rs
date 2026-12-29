//! Parity golden-vector tests for `ow-ai`.
//!
//! Mirrors `tools/parity/cases/services.dictionary.py`,
//! `tools/parity/cases/services.snippets.py`,
//! `tools/parity/cases/services.cleanup_prompts.py`,
//! and deliberate differences `a04-agent-cleanup-scope`,
//! `a13-cleanup-agent-apply-and-consent`, `a27-provider-error-text`,
//! and `a29-local-meeting-judgments`.

use std::sync::Arc;

use ow_ai::agents::{
    AgentScopeDecision, CleanupOrigin, apply_cleanup_runner, cleanup_agent_authorized,
    evaluate_agent_cleanup_scope,
};
use ow_ai::error::AiError;
use ow_ai::judge::{
    FakeJudge, FastJudge, LocalJudgePurpose, MEETING_NEEDS_LOCAL_JUDGE, REVIEW_NEEDS_LOCAL_JUDGE,
    VOICE_NEEDS_LOCAL_JUDGE, require_local_judge, route_from_settings, route_is_local,
};
use ow_ai::llm::errors::{
    CORRUPTED_SIGNATURE_SENTENCE, clean_provider_message, format_model_turn_error,
    provider_error_message, status_stream_error,
};
use ow_ai::llm::profiles::LlmProtocol;
use ow_ai::llm::protocol::{StreamDelta, StreamOptions, accumulator_for, parse_wire_response};
use ow_ai::llm::sse::SseParser;
use ow_ai::text::app_styles::{FocusIdentity, FocusSnapshot};
use ow_ai::text::dictionary::{
    apply_replacements, load_dictionary, prompt_block, recognition_phrases,
};
use ow_ai::text::prompts::{
    EffectiveCleanupLevel, LEGACY_DEFAULT_PROMPT, PRESET_HIGH_PROMPT, PRESET_LIGHT_PROMPT,
    PRESET_MEDIUM_PROMPT, SENTENCE_TERMINAL_LINES, SENTENCE_UNKNOWN_APP_LINES, base_prompt,
    custom_prompt, inline_lists_block, is_built_in_prompt, resolve_level,
};
use ow_ai::text::snippets::{expand, normalize_trigger, plan_expansion, prompt_guard};
use ow_core::{DictionaryEntry, JobSource, SnippetEntry};
use serde_json::json;

/// Load a fixture the way the app loads its settings file.
fn settings_from(saved: serde_json::Value) -> ow_core::AppSettings {
    ow_core::AppSettings::from_json_str(&saved.to_string()).expect("settings fixture")
}

fn dict_entry(term: &str, heard: &[&str], starred: bool, learned: bool) -> DictionaryEntry {
    DictionaryEntry {
        id: term.to_lowercase(),
        term: term.to_owned(),
        starred,
        heard: heard.iter().map(|s| (*s).to_owned()).collect(),
        learned,
        new: false,
        protected: false,
    }
}

fn snippet(id: &str, trigger: &str, text: &str, formatted: bool) -> SnippetEntry {
    SnippetEntry {
        id: id.to_owned(),
        trigger: trigger.to_owned(),
        text: text.to_owned(),
        formatted,
    }
}

#[test]
fn dictionary_whole_word_longest_first_and_sounds_like_parity() {
    // Golden vectors from tools/parity/cases/services.dictionary.py
    let ksenia = vec![dict_entry("Ksenia", &["sonia", "senya"], false, false)];
    assert_eq!(
        apply_replacements("Sonia and SENYA met Sonias", &ksenia),
        "Ksenia and Ksenia met Sonias"
    );

    // Longest-first and single-pass (Kubernetes is not re-replaced into Netty)
    let k8s = vec![
        dict_entry("Kubernetes", &["cooper", "cooper netties"], false, false),
        dict_entry("Netty", &["Kubernetes"], false, false),
    ];
    assert_eq!(
        apply_replacements("ship cooper netties and cooper", &k8s),
        "ship Kubernetes and Kubernetes"
    );

    // Single-pass chain does not cascade
    let chain = vec![
        dict_entry("B", &["a"], false, false),
        dict_entry("C", &["b"], false, false),
        dict_entry("D", &["c"], false, false),
    ];
    assert_eq!(apply_replacements("a b c d", &chain), "B C D d");

    // Starred term wins ties for the same "sounds like" variant
    let tie = vec![
        dict_entry("Jon", &["john"], false, false),
        dict_entry("Jonn", &["john"], true, false),
    ];
    assert_eq!(apply_replacements("john", &tie), "Jonn");

    // Learned terms never auto-replace
    let learned_only = vec![dict_entry("Ksenia", &["sonia"], false, true)];
    assert_eq!(
        apply_replacements("Sonia called", &learned_only),
        "Sonia called"
    );

    // Settings load + recognition_phrases ordering (starred first) and toggle
    let settings = settings_from(json!({
        "dictation_dictionary": [
            { "id": "a", "term": "Alpha", "starred": false, "heard": [] },
            { "id": "b", "term": "Bravo", "starred": true, "heard": [] },
            { "id": "c", "term": "  ", "starred": false, "heard": [] }
        ]
    }));
    let loaded = load_dictionary(&settings);
    assert_eq!(loaded.len(), 2);
    assert_eq!(recognition_phrases(&settings), vec!["Bravo", "Alpha"]);

    let steer_off = settings_from(json!({
        "dictation_dictionary": [{ "id": "a", "term": "Alpha" }],
        "dictionary_steer_recognition": false
    }));
    assert!(recognition_phrases(&steer_off).is_empty());

    let block = prompt_block(&loaded);
    assert!(block.contains("Bravo"));
    assert!(block.contains("Alpha"));
}

#[test]
fn snippets_placeholder_guards_and_markdown_expansion_parity() {
    // Golden vectors from tools/parity/cases/services.snippets.py
    assert_eq!(normalize_trigger("  My  Sign-Off!  "), "my sign off");
    assert_eq!(normalize_trigger("Don’t, Acme.com"), "don't acme.com");

    let all = vec![
        snippet(
            "cal",
            "my calendar link",
            "https://cal.example.com/dana?ref=email#slots",
            false,
        ),
        snippet("email", "my email", "dana@example.com", false),
        snippet("address", "my email address", "dana.lee@example.com", false),
        snippet(
            "sig",
            "my sign-off",
            "**Dana Lee**\nProduct designer\n[dana.design](https://dana.design)",
            true,
        ),
    ];

    // Whole utterance skips AI cleanup placeholders
    let whole_plan = plan_expansion("My calendar link.", &all);
    assert_eq!(
        whole_plan.whole.as_ref().map(|s| s.id.as_str()),
        Some("cal")
    );
    assert!(whole_plan.placeholders.is_empty());
    assert!(prompt_guard(&whole_plan).is_empty());

    // Longest-first inline planning + prompt guard
    let plan = plan_expansion(
        "Use my email address, or my email, or my calendar link",
        &all,
    );
    assert!(plan.whole.is_none());
    assert_eq!(plan.text, "Use [[S1]], or [[S2]], or [[S3]]");
    assert_eq!(plan.placeholders.len(), 3);
    assert_eq!(plan.placeholders[0].1.id, "address");
    assert_eq!(plan.placeholders[1].1.id, "email");
    assert_eq!(plan.placeholders[2].1.id, "cal");
    let guard = prompt_guard(&plan);
    assert!(guard.contains("[[S1]]") && guard.contains("[[S2]]") && guard.contains("[[S3]]"));

    // Existing placeholder token in raw text aborts planning (collision guard)
    let collision = plan_expansion("The [[S1]] marker and my email", &all);
    assert!(collision.whole.is_none());
    assert!(collision.placeholders.is_empty());

    // Exact placeholder expansion succeeds; dropped/duplicated/invented fails with ok=false
    let ok_exp = expand("Use [[S1]], or [[S2]], or [[S3]].", &plan);
    assert!(ok_exp.ok);
    assert_eq!(
        ok_exp.plain,
        "Use dana.lee@example.com, or dana@example.com, or https://cal.example.com/dana?ref=email#slots."
    );
    assert!(!expand("Use [[S1]] and [[S2]].", &plan).ok);
    assert!(!expand("Use [[S1]], [[S1]], [[S3]].", &plan).ok);
    assert!(!expand("Use [[S1]], [[S2]], [[S3]], [[S4]].", &plan).ok);

    // Formatted snippet produces both plain and HTML
    let sig_plan = plan_expansion("Thanks, my sign off", &all);
    let sig_exp = expand("Thanks, [[S1]]", &sig_plan);
    assert!(sig_exp.ok);
    assert!(sig_exp.plain.contains("Dana Lee"));
    assert!(sig_exp.html.contains("<b>Dana Lee</b>"));
    assert!(sig_exp.html.contains("https://dana.design"));
}

#[test]
fn cleanup_level_prompts_and_inline_lists_block_parity() {
    // Golden vectors from tools/parity/cases/services.cleanup_prompts.py
    assert_eq!(
        resolve_level(&settings_from(json!({}))),
        EffectiveCleanupLevel::None
    );
    assert_eq!(
        resolve_level(&settings_from(
            json!({ "transcript_cleanup_enabled": false, "transcript_cleanup_level": "high" })
        )),
        EffectiveCleanupLevel::None
    );
    assert_eq!(
        resolve_level(&settings_from(
            json!({ "transcript_cleanup_enabled": true })
        )),
        EffectiveCleanupLevel::Medium
    );
    assert_eq!(
        resolve_level(&settings_from(
            json!({ "transcript_cleanup_enabled": true, "transcript_cleanup_level": "light" })
        )),
        EffectiveCleanupLevel::Light
    );
    assert_eq!(
        resolve_level(&settings_from(
            json!({ "transcript_cleanup_enabled": true, "transcript_cleanup_level": "HIGH" })
        )),
        EffectiveCleanupLevel::High
    );

    assert!(is_built_in_prompt(LEGACY_DEFAULT_PROMPT));
    assert!(is_built_in_prompt(&format!("  {LEGACY_DEFAULT_PROMPT}\n")));
    assert!(!is_built_in_prompt("Write like a pirate."));

    // Legacy built-in prompt saved as transcript_cleanup_prompt does not count as custom
    let legacy_saved = settings_from(json!({
        "transcript_cleanup_enabled": true,
        "transcript_cleanup_level": "high",
        "transcript_cleanup_prompt": LEGACY_DEFAULT_PROMPT
    }));
    assert!(custom_prompt(&legacy_saved).is_empty());
    assert_eq!(
        base_prompt(&legacy_saved, EffectiveCleanupLevel::High),
        PRESET_HIGH_PROMPT
    );
    assert_eq!(
        base_prompt(&settings_from(json!({})), EffectiveCleanupLevel::Light),
        PRESET_LIGHT_PROMPT
    );
    assert_eq!(
        base_prompt(&settings_from(json!({})), EffectiveCleanupLevel::Medium),
        PRESET_MEDIUM_PROMPT
    );

    let custom_saved = settings_from(json!({
        "transcript_cleanup_enabled": true,
        "transcript_cleanup_level": "high",
        "transcript_cleanup_prompt": "  Bullet points only. "
    }));
    assert_eq!(custom_prompt(&custom_saved), "Bullet points only.");
    assert_eq!(
        base_prompt(&custom_saved, EffectiveCleanupLevel::High),
        "Bullet points only."
    );

    // inline_lists_block: unknown app & terminal get single-line rules at Medium/High, not Light or custom
    let med_on = settings_from(
        json!({ "transcript_cleanup_enabled": true, "transcript_cleanup_level": "medium" }),
    );
    let light_on = settings_from(
        json!({ "transcript_cleanup_enabled": true, "transcript_cleanup_level": "light" }),
    );
    let terminal_snap = FocusSnapshot {
        identity: Some(FocusIdentity {
            app_id: "windowsterminal.exe".to_owned(),
            app_name: "Windows Terminal".to_owned(),
            ..FocusIdentity::default()
        }),
        ..FocusSnapshot::default()
    };
    let unknown_snap = FocusSnapshot {
        identity: None,
        ..FocusSnapshot::default()
    };
    let identified_app_snap = FocusSnapshot {
        identity: Some(FocusIdentity {
            app_id: "notepad.exe".to_owned(),
            app_name: "Notepad".to_owned(),
            ..FocusIdentity::default()
        }),
        ..FocusSnapshot::default()
    };
    assert_eq!(
        inline_lists_block(&med_on, Some(&terminal_snap), None),
        SENTENCE_TERMINAL_LINES
    );
    assert_eq!(
        inline_lists_block(&med_on, None, None),
        SENTENCE_UNKNOWN_APP_LINES
    );
    assert_eq!(
        inline_lists_block(&med_on, Some(&unknown_snap), None),
        SENTENCE_UNKNOWN_APP_LINES
    );
    assert!(inline_lists_block(&med_on, Some(&identified_app_snap), None).is_empty());
    assert!(inline_lists_block(&light_on, Some(&terminal_snap), None).is_empty());
    assert!(inline_lists_block(&custom_saved, Some(&terminal_snap), None).is_empty());
}

#[test]
fn sanitized_provider_error_formatting_matches_a27_provider_error_text() {
    // Strips Bearer token, sk- key, 20+ base64+digit run, URL query string, multiline tail
    let dirty = "Rate limit exceeded for Bearer secret_token_1234567890 with sk-proj-abc1234567890 \
        at https://api.example.com/v1/chat?key=supersecret&foo=bar token=AbCdEfGhIjKlMnOpQrSt12345\n\
        second line should be dropped";
    let cleaned = clean_provider_message(dirty);
    assert!(!cleaned.contains("secret_token"));
    assert!(!cleaned.contains("sk-proj-"));
    assert!(!cleaned.contains("supersecret"));
    assert!(!cleaned.contains("AbCdEfGhIjKlMnOpQrSt12345"));
    assert!(!cleaned.contains("second line"));
    assert!(cleaned.contains("https://api.example.com/v1/chat"));

    // 200 Unicode scalar value cap
    let long = "é".repeat(250);
    assert_eq!(clean_provider_message(&long).chars().count(), 200);

    // JSON extraction across OpenAI/Anthropic/Google shapes; non-JSON never leaks raw body
    assert_eq!(
        provider_error_message(r#"{"error":{"message":"Quota exceeded"}}"#),
        "Quota exceeded"
    );
    assert_eq!(
        provider_error_message(r#"[{"error":{"message":"Google overloaded"}}]"#),
        "Google overloaded"
    );
    assert_eq!(
        provider_error_message("<html>raw provider HTML body with secrets</html>"),
        ""
    );

    assert_eq!(
        format_model_turn_error("OpenRouter", 503, "Service overloaded"),
        "OpenRouter model turn failed (HTTP 503): Service overloaded"
    );
    assert_eq!(
        format_model_turn_error("OpenRouter", 503, ""),
        "OpenRouter model turn failed (HTTP 503)"
    );

    // Corrupted thought signature sentence preserved for Gemini retry path
    let sig_err = status_stream_error(
        "Google",
        400,
        &[],
        r#"{"error":{"message":"Corrupted thought signature in turn 2"}}"#,
        false,
    );
    match sig_err {
        AiError::Stream {
            message,
            provider_message,
            ..
        } => {
            assert_eq!(message, CORRUPTED_SIGNATURE_SENTENCE);
            assert_eq!(provider_message, CORRUPTED_SIGNATURE_SENTENCE);
        }
        other => panic!("expected AiError::Stream, got {other:?}"),
    }
}

#[test]
fn whatwg_sse_parser_and_tool_call_streaming_parity() {
    // Split UTF-8 BOM, CRLF across chunk boundaries, OpenRouter comment lines, and streamed tool call
    let raw_stream = concat!(
        "\u{FEFF}",
        ": OPENROUTER PROCESSING\r\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"patch_state\",\"arguments\":\"{\\\"op\\\":\"}}]}}]}\r\n\r\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"set_topic\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":8,\"total_tokens\":20}}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    );

    let mut parser = SseParser::new();
    let mut acc = accumulator_for(LlmProtocol::Chat);
    let mut deltas = Vec::new();

    // Feed 5 bytes at a time to stress BOM + CRLF boundary splitting
    for chunk in raw_stream.as_bytes().chunks(5) {
        parser.feed(chunk, |ev| {
            acc.on_event(&ev, &mut |d| deltas.push(d))
                .expect("accumulate sse event");
        });
    }
    parser.finish(|ev| {
        acc.on_event(&ev, &mut |d| deltas.push(d))
            .expect("finish sse");
    });

    assert!(acc.is_complete());
    let reply = acc
        .finish_reply(&mut |d| deltas.push(d))
        .expect("finish reply");
    let parsed = parse_wire_response(LlmProtocol::Chat, &reply, StreamOptions::default())
        .expect("parse accumulated reply");

    assert_eq!(parsed.finish_reason, "tool_calls");
    assert_eq!(parsed.tool_calls.len(), 1);
    assert_eq!(parsed.tool_calls[0].id, "call_1");
    assert_eq!(parsed.tool_calls[0].function.name, "patch_state");
    assert_eq!(
        parsed.tool_calls[0].function.arguments,
        r#"{"op":"set_topic"}"#
    );
    assert_eq!(parsed.usage.as_ref().map(|u| u.total_tokens), Some(20));
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ToolCallStart));
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ToolCallDelta));
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ToolCallEnd));
}

#[test]
fn require_local_judge_and_installed_agent_minimal_cleanup_scope() {
    // a29-local-meeting-judgments: only local judges are accepted for meeting features
    let local_judge: Arc<dyn FastJudge> = Arc::new(FakeJudge::new("local-jev", true));
    let cloud_judge: Arc<dyn FastJudge> = Arc::new(FakeJudge::new("cloud-jev", false));

    assert!(require_local_judge(Some(local_judge), LocalJudgePurpose::VoiceCommands).is_ok());

    for (purpose, expected_msg) in [
        (LocalJudgePurpose::VoiceCommands, VOICE_NEEDS_LOCAL_JUDGE),
        (LocalJudgePurpose::InsightReview, REVIEW_NEEDS_LOCAL_JUDGE),
        (
            LocalJudgePurpose::LiveMeetingSignals,
            MEETING_NEEDS_LOCAL_JUDGE,
        ),
    ] {
        let err_cloud = require_local_judge(Some(Arc::clone(&cloud_judge)), purpose)
            .err()
            .expect("cloud judge must be refused");
        assert_eq!(err_cloud.to_string(), expected_msg);

        let err_none = require_local_judge(None, purpose)
            .err()
            .expect("missing judge must be refused");
        assert_eq!(err_none.to_string(), expected_msg);
    }

    assert!(!route_is_local(&settings_from(
        json!({ "typesafe_provider": "typesafe" })
    )));
    assert!(!route_is_local(&settings_from(
        json!({ "typesafe_provider": "openrouter" })
    )));
    let ollama_settings = settings_from(json!({
        "typesafe_provider": "text_model",
        "typesafe_text_model": "meeting",
        "meeting_llm_provider": "ollama",
        "meeting_llm_model": "llama3.2"
    }));
    assert!(route_from_settings(&ollama_settings).is_local());

    // a13-cleanup-agent-apply-and-consent + a04-agent-cleanup-scope
    let mut settings = settings_from(json!({}));
    assert!(matches!(
        apply_cleanup_runner(&mut settings, "claude_code", "haiku", None),
        Err(AiError::ConsentRequired(_))
    ));
    assert!(matches!(
        apply_cleanup_runner(&mut settings, "claude_code", "haiku", Some("codex")),
        Err(AiError::ConsentRequired(_))
    ));
    apply_cleanup_runner(&mut settings, "claude_code", "haiku", Some("claude_code"))
        .expect("named confirmation commits agent");
    assert!(cleanup_agent_authorized(&settings, "claude_code"));
    assert!(!cleanup_agent_authorized(&settings, "codex"));

    // Minimal scope allowed ONLY for user-started local dictation without external program edits
    assert_eq!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Hotkey),
            false
        ),
        AgentScopeDecision::AllowMinimalScope
    );
    assert_eq!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Ui),
            false
        ),
        AgentScopeDecision::AllowMinimalScope
    );
    assert!(matches!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Hotkey),
            true
        ),
        AgentScopeDecision::Deny(_)
    ));
    assert!(matches!(
        evaluate_agent_cleanup_scope(
            &settings,
            "claude_code",
            CleanupOrigin::LocalDictation(JobSource::Api),
            false
        ),
        AgentScopeDecision::Deny(_)
    ));
    assert!(matches!(
        evaluate_agent_cleanup_scope(&settings, "claude_code", CleanupOrigin::CommandMode, false),
        AgentScopeDecision::Deny(_)
    ));
    assert!(matches!(
        evaluate_agent_cleanup_scope(&settings, "claude_code", CleanupOrigin::Transform, false),
        AgentScopeDecision::Deny(_)
    ));
    assert!(matches!(
        evaluate_agent_cleanup_scope(&settings, "claude_code", CleanupOrigin::Upload, false),
        AgentScopeDecision::Deny(_)
    ));

    // Switching back to built-in/API provider clears consent
    apply_cleanup_runner(&mut settings, "openrouter", "openrouter/free", None)
        .expect("switch back to built-in");
    assert!(!cleanup_agent_authorized(&settings, "claude_code"));
}
