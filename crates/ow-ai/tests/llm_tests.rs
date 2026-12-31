use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use ow_ai::error::{AiError, CancelToken};
use ow_ai::llm::catalog::{
    describe_llama_cpp_model, describe_lm_studio, describe_localai, describe_ollama_model,
    describe_vllm_model, effective_level, endpoint_levels, filter_openai_chat_models,
    forget_server_specs, model_spec, nearest_level, server_root, server_specs_known, spec_by_name,
    spec_from_mapping,
};
use ow_ai::llm::client::{
    HttpLlmClient, HttpResponse, MockHttpTransport, MockLlmClient, NEEDS_SELECTION_MESSAGE,
    NEEDS_SELECTION_SENTINEL, TextLlmClient, TranscriptCleanupClient,
};
use ow_ai::llm::errors::{
    CORRUPTED_SIGNATURE_SENTENCE, clean_provider_message, format_model_turn_error,
    provider_error_message,
};
use ow_ai::llm::profiles::{
    LlmProtocol, MAX_CUSTOM_PROFILES, builtin_profile, builtin_profiles, consent_destination,
    is_loopback_url, normalize_base_url, normalize_local_server_url, provider_headers,
    remove_custom_profile, save_local_server, upsert_custom_profile,
};
use ow_ai::llm::protocol::{GenerateRequest, StreamDelta, StreamEvent, StreamOptions};
use ow_ai::llm::sse::SseParser;
use ow_core::ReasoningEffort;
use serde_json::json;

/// Load a fixture the way the app loads its settings file.
fn settings_from(saved: serde_json::Value) -> ow_core::AppSettings {
    ow_core::AppSettings::from_json_str(&saved.to_string()).expect("settings fixture")
}

#[test]
fn provider_catalog_custom_limits_and_openwhisper_attribution() {
    let builtins = builtin_profiles();
    for required in [
        "openai",
        "openrouter",
        "anthropic",
        "google",
        "groq",
        "ollama",
        "lm_studio",
        "vllm",
        "llama_cpp",
        "localai",
    ] {
        assert!(
            builtins.iter().any(|p| p.id == required),
            "missing builtin {required}"
        );
    }

    // Attribution headers must say OpenWhisper and never FioriVoce.
    let or = builtin_profile("openrouter").unwrap();
    let headers = provider_headers(&or, None);
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "X-Title" && v == "RustyWhisper")
    );
    for (_, v) in &headers {
        assert!(!v.to_lowercase().contains("fiorivoce"));
    }
    assert_eq!(consent_destination(&or), "OpenRouter (openrouter.ai)");

    let ollama = builtin_profile("ollama").unwrap();
    assert!(ollama.is_local());
    assert!(consent_destination(&ollama).starts_with("your local server at"));

    assert!(is_loopback_url(Some("http://127.0.0.1:11434/v1")));
    assert!(is_loopback_url(Some("http://localhost:1234/v1")));
    assert!(is_loopback_url(Some("http://[::1]:8000/v1")));
    assert!(!is_loopback_url(Some("https://api.openai.com/v1")));

    assert_eq!(
        normalize_base_url("https://example.com/v1/#frag").unwrap(),
        "https://example.com/v1"
    );
    assert_eq!(
        normalize_local_server_url("http://127.0.0.1:11434").unwrap(),
        "http://127.0.0.1:11434/v1"
    );
    assert!(normalize_local_server_url("http://user:pass@127.0.0.1:11434").is_err());

    // Custom endpoints capped at 50.
    let mut settings = settings_from(json!({}));
    for i in 0..MAX_CUSTOM_PROFILES {
        let p = upsert_custom_profile(
            &mut settings,
            &format!("Endpoint {i}"),
            &format!("http://127.0.0.1:{}/v1", 9000 + i),
            "",
            None,
            None,
        )
        .expect("create custom");
        assert!(p.id.starts_with("custom_"));
    }
    let overflow = upsert_custom_profile(
        &mut settings,
        "Too Many",
        "http://127.0.0.1:9999/v1",
        "",
        None,
        None,
    );
    assert!(overflow.is_err());

    let first_id = settings.ai.text_llm_profiles[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(remove_custom_profile(&mut settings, &first_id).unwrap());
    assert!(remove_custom_profile(&mut settings, "openai").is_err());

    save_local_server(
        &mut settings,
        "ollama",
        "http://127.0.0.1:22434",
        "OLLAMA_KEY",
    )
    .unwrap();
    assert_eq!(
        settings.extra["ollama_base_url"],
        "http://127.0.0.1:22434/v1"
    );
}

#[test]
fn thinking_levels_model_catalog_and_local_describers() {
    let offered = vec![ReasoningEffort::Low, ReasoningEffort::High];
    // Medium ties between Low and High -> lower wins.
    assert_eq!(
        nearest_level(ReasoningEffort::Medium, &offered),
        Some(ReasoningEffort::Low)
    );
    assert_eq!(
        effective_level(ReasoningEffort::Ultra, &offered),
        ReasoningEffort::High
    );
    assert_eq!(
        effective_level(ReasoningEffort::High, &[]),
        ReasoningEffort::Off
    );

    let openai = builtin_profile("openai").unwrap();
    let o3_levels = endpoint_levels(Some(&openai), "o3-mini");
    assert!(o3_levels.contains(&ReasoningEffort::High));
    assert!(endpoint_levels(Some(&openai), "gpt-4o").is_empty());

    let filtered = filter_openai_chat_models(&[
        "gpt-4o".to_owned(),
        "gpt-4o-realtime-preview".to_owned(),
        "whisper-1".to_owned(),
        "o3-mini".to_owned(),
        "text-embedding-3-large".to_owned(),
    ]);
    assert_eq!(filtered, vec!["gpt-4o", "o3-mini"]);

    // Local describers
    assert_eq!(
        server_root("http://127.0.0.1:11434/v1"),
        "http://127.0.0.1:11434"
    );
    let ollama_chat = describe_ollama_model(&json!({
        "capabilities": ["completion", "tools", "thinking"],
        "parameters": "num_ctx 65536",
        "model_info": { "qwen3.context_length": 131072 }
    }))
    .expect("ollama chat spec");
    assert!(ollama_chat.tools);
    assert!(ollama_chat.reasoning);
    assert_eq!(ollama_chat.context_window, 65_536);
    assert!(describe_ollama_model(&json!({ "capabilities": ["embedding"] })).is_none());
    assert!(spec_by_name("nomic-embed-text").is_none());
    assert!(describe_vllm_model(&json!({ "id": "llama-3", "max_model_len": 16384 })).is_some());
    assert!(
        describe_llama_cpp_model(&json!({ "id": "mistral", "meta": { "n_ctx_train": 8192 } }))
            .is_some()
    );
    let lms = describe_lm_studio(
        &["chat-m".to_owned(), "emb-m".to_owned()],
        &json!({
            "models": [
                { "key": "chat-m", "type": "llm", "max_context_length": 32768 },
                { "key": "emb-m", "type": "embeddings" }
            ]
        }),
        false,
    );
    assert!(lms["chat-m"].is_some());
    assert!(lms["emb-m"].is_none());
    let lai = describe_localai(
        &["m1".to_owned(), "e1".to_owned()],
        &json!({ "m1": ["chat"], "e1": ["embeddings"] }),
    );
    assert!(lai["m1"].is_some());
    assert!(lai["e1"].is_none());

    let clamped = spec_from_mapping(&json!({
        "protocol": "anthropic",
        "context_window": 99999999,
        "max_output_tokens": 5
    }))
    .unwrap();
    assert_eq!(clamped.protocol, LlmProtocol::Anthropic);
    assert_eq!(clamped.context_window, 2_000_000);
    assert_eq!(clamped.max_output_tokens, 16);
}

#[test]
fn sanitized_provider_error_formatting_strips_secrets_and_urls() {
    let dirty = r#"{"error":{"message":"Auth failed for Bearer secret_token_12345 and sk-proj-99999999999999 at https://api.example.com/v1?api_key=abc123 with token ABCDEFGHIJKLMNOPQRSTUVWXYZ012345\nSecond line leaked"}}"#;
    let cleaned = provider_error_message(dirty);
    assert!(!cleaned.contains("secret_token"));
    assert!(!cleaned.contains("sk-proj"));
    assert!(!cleaned.contains("api_key=abc123"));
    assert!(!cleaned.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ012345"));
    assert!(!cleaned.contains("Second line"));
    assert!(cleaned.contains("https://api.example.com/v1"));

    // Google array error shape
    let google_err = r#"[{"error":{"message":"Quota exceeded for model"}}]"#;
    assert_eq!(
        format_model_turn_error("Google", 429, &provider_error_message(google_err)),
        "Google model turn failed (HTTP 429): Quota exceeded for model"
    );

    // Raw HTML / non-JSON body never leaks
    assert_eq!(provider_error_message("<html>502 Bad Gateway</html>"), "");
    assert_eq!(
        format_model_turn_error(
            "OpenRouter",
            502,
            &provider_error_message("<html>bad</html>")
        ),
        "OpenRouter model turn failed (HTTP 502)"
    );

    // Long message truncated to 200 code points
    let long = "x ".repeat(150);
    assert!(clean_provider_message(&long).chars().count() <= 200);
}

#[test]
fn sse_parser_handles_bom_cr_lf_crlf_comments_multiline_and_single_byte_splits() {
    let raw = "\u{FEFF}: OPENROUTER PROCESSING\r\nid: 42\rretry: 1500\nevent: custom\r\ndata: line1\ndata: line2\r\n\ndata: trailing_without_blank";
    let mut parser = SseParser::new();
    let mut events = Vec::new();
    // Feed one byte at a time to stress-test BOM and CRLF splitting!
    for byte in raw.as_bytes() {
        parser.feed(&[*byte], |ev| events.push(ev));
    }
    parser.finish(|ev| events.push(ev));

    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event, "custom");
    assert_eq!(events[0].id, "42");
    assert_eq!(events[0].retry_ms, Some(1500));
    assert_eq!(events[0].data, "line1\nline2");

    assert_eq!(events[1].event, "message");
    assert_eq!(events[1].data, "trailing_without_blank");
}

#[tokio::test]
async fn chat_completions_streaming_and_non_streaming_agree_with_reasoning_and_tool_calls() {
    let transport = Arc::new(MockHttpTransport::new());
    let client = HttpLlmClient::with_transport(transport.clone());
    let profile = builtin_profile("openrouter").unwrap();

    // Queue non-streaming reply
    transport.push_json(
        200,
        json!({
            "choices": [{
                "index": 0,
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": "Checking now.",
                    "reasoning_content": "Need tool",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "patch_state", "arguments": "{\"op\":\"add\"}" }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        }),
    );

    let non_stream = client
        .complete(
            &profile,
            "or-key",
            GenerateRequest::simple("deepseek/deepseek-r1", "sys", "hi"),
        )
        .await
        .expect("chat complete");

    // Queue equivalent SSE stream
    transport.push_sse(
        200,
        vec![
            ": OPENROUTER PROCESSING\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Need \"}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"tool\"}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking \"}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"now.\"}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"patch_state\",\"arguments\":\"{\\\"op\\\":\"}}]}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"add\\\"}\"}}]}}]}\n\n".to_owned(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n".to_owned(),
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ],
    );

    let mut deltas: Vec<StreamEvent> = Vec::new();
    let streamed = client
        .stream_with_tools(
            &profile,
            "or-key",
            GenerateRequest::simple("deepseek/deepseek-r1", "sys", "hi"),
            StreamOptions::default(),
            &mut |ev| deltas.push(ev),
        )
        .await
        .expect("chat stream");

    assert_eq!(streamed, non_stream);
    assert_eq!(streamed.text, "Checking now.");
    assert_eq!(streamed.tool_calls.len(), 1);
    assert_eq!(streamed.tool_calls[0].function.name, "patch_state");
    assert_eq!(streamed.assistant_message["reasoning_content"], "Need tool");
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ThinkingStart));
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ThinkingEnd));
    assert!(deltas.iter().any(|d| d.kind == StreamDelta::ToolCallEnd));

    // Verify OpenWhisper attribution header was sent on the wire
    let recorded = transport.recorded_requests();
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded[1]
            .headers
            .iter()
            .any(|(k, v)| k == "X-Title" && v == "RustyWhisper")
    );
}

#[tokio::test]
async fn responses_anthropic_and_google_sse_streams_and_opaque_replay() {
    let transport = Arc::new(MockHttpTransport::new());
    let client = HttpLlmClient::with_transport(transport.clone());

    // 1. OpenAI Responses API SSE with encrypted reasoning + function_call
    let mut openai = builtin_profile("openai").unwrap();
    openai.protocol = LlmProtocol::Responses;
    transport.push_sse(
        200,
        vec![
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\"}}\n\n".to_owned(),
            "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"output_index\":0,\"delta\":\"Thinking\"}\n\n".to_owned(),
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0}\n\n".to_owned(),
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"function_call\",\"call_id\":\"fc_1\",\"name\":\"noop\"}}\n\n".to_owned(),
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"{}\"} \n\n".to_owned(),
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1}\n\n".to_owned(),
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":4,\"total_tokens\":16},\"output\":[{\"type\":\"reasoning\",\"encrypted_content\":\"enc_blob\"},{\"type\":\"function_call\",\"call_id\":\"fc_1\",\"name\":\"noop\",\"arguments\":\"{}\"}]}}\n\n".to_owned(),
        ],
    );
    let mut r_deltas = Vec::new();
    let r_res = client
        .stream_with_tools(
            &openai,
            "sk-openai",
            GenerateRequest::simple("o4-mini", "sys", "ping"),
            StreamOptions::default(),
            &mut |e| r_deltas.push(e),
        )
        .await
        .expect("responses stream");
    assert_eq!(r_res.tool_calls[0].id, "fc_1");
    assert_eq!(
        r_res.assistant_message["_responses"][0]["encrypted_content"],
        "enc_blob"
    );
    assert!(
        r_deltas
            .iter()
            .any(|d| d.kind == StreamDelta::ToolCallStart)
    );

    // 2. Anthropic Messages SSE with thinking + signature_delta + tool_use
    let anthropic = builtin_profile("anthropic").unwrap();
    transport.push_sse(
        200,
        vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":20}}}\n\n".to_owned(),
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n".to_owned(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Plan\"}}\n\n".to_owned(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_abc\"}}\n\n".to_owned(),
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".to_owned(),
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"ask_question\",\"input\":{}}}\n\n".to_owned(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"q\\\":\\\"ok\\\"}\"}}\n\n".to_owned(),
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n".to_owned(),
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":8}}\n\n".to_owned(),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_owned(),
        ],
    );
    let mut a_deltas = Vec::new();
    let a_res = client
        .stream_with_tools(
            &anthropic,
            "ant-key",
            GenerateRequest::simple("claude-sonnet-4-20250514", "sys", "hi"),
            StreamOptions::default(),
            &mut |e| a_deltas.push(e),
        )
        .await
        .expect("anthropic stream");
    assert_eq!(a_res.tool_calls[0].id, "tu_1");
    assert_eq!(
        a_res.assistant_message["_anthropic"][0]["signature"],
        "sig_abc"
    );
    assert_eq!(a_res.usage.as_ref().unwrap().total_tokens, 28);

    // 3. Google generateContent SSE with thought part + thoughtSignature + text
    let google = builtin_profile("google").unwrap();
    transport.push_sse(
        200,
        vec![
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"internal\",\"thought\":true,\"thoughtSignature\":\"gsig1\"}]}}]}\n\n".to_owned(),
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello!\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":3,\"totalTokenCount\":8}}\n\n".to_owned(),
        ],
    );
    let mut g_deltas = Vec::new();
    let g_res = client
        .stream_with_tools(
            &google,
            "goog-key",
            GenerateRequest::simple("gemini-2.5-flash", "sys", "hi"),
            StreamOptions::default(),
            &mut |e| g_deltas.push(e),
        )
        .await
        .expect("google stream");
    assert_eq!(g_res.text, "Hello!");
    assert_eq!(
        g_res.assistant_message["_google"][0]["thoughtSignature"],
        "gsig1"
    );
    assert!(
        g_deltas
            .iter()
            .any(|d| d.kind == StreamDelta::ThinkingDelta && d.text == "internal")
    );

    let reqs = transport.recorded_requests();
    assert!(reqs[0].url.ends_with("/responses"));
    assert!(
        reqs[1]
            .headers
            .iter()
            .any(|(k, v)| k == "x-api-key" && v == "ant-key")
    );
    assert!(reqs[2].url.contains(":streamGenerateContent?alt=sse"));
    assert!(
        reqs[2]
            .headers
            .iter()
            .any(|(k, v)| k == "x-goog-api-key" && v == "goog-key")
    );
}

#[tokio::test]
async fn stream_errors_length_settle_key_verify_and_local_discovery() {
    let transport = Arc::new(MockHttpTransport::new());
    let client = HttpLlmClient::with_transport(transport.clone());
    let google = builtin_profile("google").unwrap();

    // HTTP 400 corrupted thought signature preserves fixed sentence
    transport.push_sse_with_headers(
        400,
        vec![("Content-Type".to_owned(), "application/json".to_owned())],
        vec![Ok(Bytes::from(
            r#"{"error":{"message":"Corrupted thought signature in part 0"}}"#,
        ))],
    );
    let sig_err = client
        .stream_with_tools(
            &google,
            "k",
            GenerateRequest::simple("gemini-2.5-flash", "", "hi"),
            StreamOptions::default(),
            &mut |_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(sig_err.to_string(), CORRUPTED_SIGNATURE_SENTENCE);
    assert!(!sig_err.is_transient());

    // HTTP 429 transient with retry-after-ms
    transport.push_sse_with_headers(
        429,
        vec![("retry-after-ms".to_owned(), "1500".to_owned())],
        vec![Ok(Bytes::from(
            r#"{"error":{"message":"Rate limit exceeded"}}"#,
        ))],
    );
    let rl_err = client
        .stream_with_tools(
            &google,
            "k",
            GenerateRequest::simple("gemini-2.5-flash", "", "hi"),
            StreamOptions::default(),
            &mut |_| {},
        )
        .await
        .unwrap_err();
    assert!(rl_err.is_transient());
    assert_eq!(rl_err.http_status(), Some(429));
    if let AiError::Stream { retry_after_s, .. } = rl_err {
        assert_eq!(retry_after_s, Some(1.5));
    } else {
        panic!("expected Stream error");
    }

    // Chat Completions settles a length stop with partial text. GPT-4o now
    // uses Responses, so this legacy chat fixture uses GPT-4.
    let openai = builtin_profile("openai").unwrap();
    transport.push_sse(
        200,
        vec![
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Cut off\"},\"finish_reason\":\"length\"}]}\n\n".to_owned(),
            "data: [DONE]\n\n".to_owned(),
        ],
    );
    let settled = client
        .stream_with_tools(
            &openai,
            "k",
            GenerateRequest::simple("gpt-4", "", "hi"),
            StreamOptions {
                settle_length_stop: true,
            },
            &mut |_| {},
        )
        .await
        .expect("settled length stop");
    assert_eq!(settled.text, "Cut off");
    assert_eq!(settled.finish_reason, "length");

    // Key verification (OpenRouter /auth/key, 200 vs 401)
    let or = builtin_profile("openrouter").unwrap();
    transport.push_json(200, json!({"data": {"label": "ok"}}));
    let ok = client.verify_key(&or, "key", &CancelToken::new()).await;
    assert!(ok.ok);
    assert!(ok.detail.contains("openrouter.ai accepted the key."));

    transport.push_buffered(Ok(HttpResponse {
        status: 401,
        headers: vec![],
        body: "secret sk-12345 echoed".to_owned(),
    }));
    let bad = client
        .verify_key(&or, "sk-12345", &CancelToken::new())
        .await;
    assert!(!bad.ok);
    assert!(!bad.detail.contains("sk-12345"));
    assert!(bad.detail.contains("HTTP 401"));

    // Local Ollama discovery populates server spec cache
    forget_server_specs();
    let ollama = builtin_profile("ollama").unwrap();
    transport.push_json(
        200,
        json!({ "data": [{ "id": "qwen3:8b" }, { "id": "nomic-embed-text" }] }),
    );
    transport.push_json(
        200,
        json!({ "capabilities": ["completion", "tools"], "parameters":"num_ctx 40960" }),
    );
    transport.push_json(200, json!({ "capabilities": ["embedding"] }));
    let discovered = client
        .discover_local_models(&ollama, None, &CancelToken::new())
        .await
        .expect("discover ollama");
    assert_eq!(discovered, vec!["qwen3:8b"]);
    assert!(server_specs_known(ollama.effective_base_url()));
    assert_eq!(
        model_spec(&ollama, "qwen3:8b").unwrap().context_window,
        40_960
    );
}

#[tokio::test]
async fn cleanup_client_retries_transient_cancels_and_rewrites() {
    let mock = Arc::new(MockLlmClient::new());
    let profile = builtin_profile("openrouter").unwrap();
    let cleaner = TranscriptCleanupClient::new(
        mock.clone(),
        profile,
        "openrouter/free",
        "key",
        ReasoningEffort::Off,
    )
    .with_retry_delay(Duration::from_millis(1));

    // Transient failure followed by success retries once and succeeds.
    mock.push_completion(Err(AiError::Stream {
        message: "Connection error.".to_owned(),
        status: Some(503),
        transient: true,
        retry_after_s: None,
        output_seen: false,
        provider_message: String::new(),
    }));
    mock.push_text_reply("Cleaned text.");

    let res = cleaner
        .cleanup("um cleaned text", "", None, None, &CancelToken::new())
        .await;
    assert_eq!(res.error, None);
    assert_eq!(res.text, "Cleaned text.");

    // Pre-cancelled token sends zero requests.
    let cancel = CancelToken::new();
    cancel.cancel();
    let before = mock.recorded_requests().len();
    let canceled = cleaner.cleanup("hello", "", None, None, &cancel).await;
    assert_eq!(canceled.error.as_deref(), Some("canceled"));
    assert_eq!(mock.recorded_requests().len(), before);

    // Rewrite sentinel <<NEEDS_SELECTION>> translates to user refusal.
    mock.push_text_reply(NEEDS_SELECTION_SENTINEL);
    let err = cleaner
        .rewrite("", "make it shorter", "", "", &CancelToken::new())
        .await
        .unwrap_err();
    assert_eq!(err, NEEDS_SELECTION_MESSAGE);

    // Polish rule works
    mock.push_text_reply(r#"Always spell my name "Alex Rivera"."#);
    let polished = cleaner
        .polish_rule("always spell my name alex rivera", &CancelToken::new())
        .await;
    assert!(polished.error.is_none());
    assert!(polished.text.contains("Alex Rivera"));
}
