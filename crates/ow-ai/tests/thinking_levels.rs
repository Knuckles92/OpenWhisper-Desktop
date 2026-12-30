//! Python services/ai/thinking_levels.py and text_model_catalog.py parity.
use ow_ai::CancelToken;
use ow_ai::llm::{
    catalog::{agent_levels, codex_levels, effective_level, endpoint_levels, model_spec},
    client::{HttpLlmClient, MockHttpTransport, TranscriptCleanupClient},
    profiles::{LlmProtocol, builtin_profile},
    protocol::{GenerateRequest, build_wire_request},
};
use ow_core::ReasoningEffort::{self, High, Low, Max, Medium, Minimal, Off, Ultra, Xhigh};
use serde_json::{Value, json};
use std::{fs, sync::Arc};

#[test]
fn agent_efforts_use_configured_models_and_common_cached_levels() {
    assert_eq!(
        agent_levels("claude_code", ""),
        [Low, Medium, High, Xhigh, Max]
    );
    assert_eq!(agent_levels("opencode_cli", ""), [Low, Medium, High]);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert_eq!(codex_levels("unknown", dir), [Low, Medium, High]);
    fs::write(dir.join("config.toml"), "model = \"alpha\"").unwrap();
    fs::write(dir.join("models_cache.json"), json!({"models":[
        {"slug":"alpha", "supported_reasoning_levels":[{"effort":"high"},{"effort":"low"},{"effort":"xhigh"}]},
        {"slug":"beta", "supported_reasoning_levels":[{"effort":"low"},{"effort":"high"},{"effort":"medium"}]}
    ]}).to_string()).unwrap();
    assert_eq!(codex_levels("", dir), [Low, High, Xhigh]);
    assert_eq!(codex_levels("beta", dir), [Low, Medium, High]);
    assert_eq!(codex_levels("unknown", dir), [Low, High]);
    assert_eq!(effective_level(Medium, &codex_levels("unknown", dir)), Low);
    assert_eq!(effective_level(Off, &codex_levels("", dir)), Low);
}

#[tokio::test]
async fn local_catalogs_remember_the_controls_actually_accepted_by_each_server() {
    use ow_ai::llm::{AUTH_FREE_API_KEY, TextLlmClient};
    let cancel = CancelToken::new();
    for (server, expected, context, details) in [
        ("vllm", vec![Off, Low, Medium, High], 17000, None),
        ("llama_cpp", vec![Off, Low, Medium, High], 18000, None),
        (
            "ollama",
            vec![Off, Low, Medium, High],
            4096,
            Some(
                json!({"capabilities":["completion","thinking"], "model_info":{"test.context_length":65536}}),
            ),
        ),
        (
            "lm_studio",
            vec![Low, High],
            9000,
            Some(json!({"models":[{
                "key":"test","type":"llm","max_context_length":30000,
                "loaded_instances":[{},{"config":{"context_length":9000}}],
                "capabilities":{"reasoning":{"allowed_options":["low","high","unsupported"]}}
            }]})),
        ),
        (
            "localai",
            vec![Off, Low, Medium, High],
            22000,
            Some(json!({"data":[
                {"id":"test","context_size":22000,"capabilities":["chat","tools","thinking"]},
                {"id":"other","capabilities":["embeddings"]}
            ]})),
        ),
    ] {
        let transport = Arc::new(MockHttpTransport::new());
        let client = HttpLlmClient::with_transport(transport.clone());
        let profile = builtin_profile(server).unwrap();
        let mut rows = vec![json!({"id":"test", "max_model_len":17000,"meta":{"n_ctx":18000}})];
        if server == "localai" {
            rows.push(json!({"id":"other"}));
        }
        transport.push_json(200, json!({"data":rows}));
        if let Some(payload) = details {
            transport.push_json(200, payload);
        }
        let models = client
            .list_models(&profile, AUTH_FREE_API_KEY, None, &cancel)
            .await
            .unwrap();
        assert_eq!(models, ["test"], "{server}");
        assert_eq!(
            endpoint_levels(Some(&profile), "test"),
            expected,
            "{server}"
        );
        let spec = model_spec(&profile, "test").unwrap();
        assert_eq!(spec.context_window, context, "{server}");
        if server != "lm_studio" {
            let mut req = GenerateRequest::simple("test", "", "hi");
            req.reasoning_level = Some("off".into());
            let wire = build_wire_request(&profile, &spec, "", &req, false).unwrap();
            assert_eq!(wire.body["reasoning_effort"], "none", "{server}");
        }
        assert!(transport.recorded_requests().iter().all(|request| {
            !request
                .headers
                .iter()
                .any(|(name, _)| name == "Authorization")
        }));
    }
}

#[tokio::test]
async fn ordinary_http_catalogs_and_key_diagnostics_keep_the_saved_address() {
    use ow_ai::llm::{TextLlmClient, profiles::parse_custom_profile};
    let profile = parse_custom_profile(&json!({
        "id":"custom_team","name":"Private gateway","protocol":"responses",
        "base_url":"http://example.invalid:8888/team/v1","api_key_env":"TEAM_KEY"
    }))
    .unwrap();
    let transport = Arc::new(MockHttpTransport::new());
    let client = HttpLlmClient::with_transport(transport.clone());
    let cancel = CancelToken::new();
    let key = "mock-private-credential";
    for _ in 0..2 {
        transport.push_json(200, json!({"data":[{"id":"z"},{"id":"a"},{"id":"z"}]}));
    }
    let models = client
        .list_models(&profile, key, Some("newest"), &cancel)
        .await
        .unwrap();
    assert_eq!(models, ["a", "z"]);
    let verified = client.verify_key(&profile, key, &cancel).await;
    assert!(verified.ok && verified.detail.contains("example.invalid"));
    transport.push_json(401, json!({"message":key}));
    let denied = client.verify_key(&profile, key, &cancel).await;
    assert!(!denied.ok && denied.detail.contains("HTTP 401") && !denied.detail.contains(key));
    let requests = transport.recorded_requests();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|req| {
        req.method == "GET"
            && req.url == "http://example.invalid:8888/team/v1/models"
            && req.headers.iter().any(|(name, value)| {
                name == "Authorization" && value == "Bearer mock-private-credential"
            })
    }));
}

fn levels(provider: &str, model: &str) -> Vec<ReasoningEffort> {
    endpoint_levels(builtin_profile(provider).as_ref(), model)
}

#[test]
fn api_efforts_merge_overrides_with_base_levels_and_defaults() {
    let base = [Off, Low, Medium, High];
    assert_eq!(levels("openrouter", "non-reasoning"), base);
    assert_eq!(levels("openai", ""), base);
    assert_eq!(levels("openai", "ft:gpt-5:org:name"), base);
    assert!(levels("openai", "gpt-4o").is_empty());
    assert!(levels("groq", "qwen3").is_empty());
    assert_eq!(
        levels("opencode_go", "gpt-5.6-luna"),
        [Low, Medium, High, Xhigh, Max]
    );
    assert_eq!(levels("opencode_go", "deepseek-v4-pro"), [Off, High, Max]);
    assert!(levels("opencode_go", "glm-5.2").is_empty());
    assert!(levels("opencode_zen", "claude-sonnet-5").is_empty());
    let mut local = builtin_profile("ollama").unwrap();
    local.model_metadata = Some(json!({"model":"local", "reasoning_format":"openai",
        "thinking_levels":{"off":"none","minimal":"minimal","high":null}}));
    assert_eq!(
        endpoint_levels(Some(&local), "local"),
        [Off, Minimal, Low, Medium]
    );
    assert!(endpoint_levels(Some(&local), "other").is_empty());
    let snapshot = ow_ai::llm::profiles::snapshot_for_model(&local, "local");
    let saved = ow_ai::llm::profiles::TextLlmSnapshot::from_json(&snapshot.to_json())
        .unwrap()
        .unwrap();
    assert_eq!(
        endpoint_levels(Some(&saved.to_profile()), "local"),
        [Off, Minimal, Low, Medium]
    );
}

#[test]
fn reviewed_routes_choose_the_correct_protocol_and_gateway_authentication() {
    let zen = builtin_profile("opencode_zen").unwrap();
    for (model, protocol, suffix) in [
        ("gpt-5.5", LlmProtocol::Responses, "/responses"),
        ("claude-sonnet-5", LlmProtocol::Anthropic, "/messages"),
        (
            "gemini-3.8-flash",
            LlmProtocol::Google,
            "/models/gemini-3.8-flash:generateContent",
        ),
        ("glm-5.3", LlmProtocol::Chat, "/chat/completions"),
    ] {
        let spec = model_spec(&zen, model).unwrap();
        assert_eq!(spec.protocol, protocol);
        let wire = build_wire_request(
            &zen,
            &spec,
            "fake",
            &GenerateRequest::simple(model, "", "hi"),
            false,
        )
        .unwrap();
        assert!(wire.url.ends_with(suffix), "{}", wire.url);
        assert!(
            wire.headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer fake")
        );
    }
    assert!(model_spec(&zen, "not-reviewed").is_err());
    let openai = builtin_profile("openai").unwrap();
    for id in ["o3-mini", "ft:gpt-4o:org", "gpt-4.1", "gpt-5", "gpt-6-luna"] {
        assert_eq!(
            model_spec(&openai, id).unwrap().protocol,
            LlmProtocol::Responses
        );
    }
    assert_eq!(
        model_spec(&openai, "gpt-4o-search-preview")
            .unwrap()
            .protocol,
        LlmProtocol::Chat
    );
}

async fn cleanup(provider: &str, model: &str, saved: ReasoningEffort) -> Value {
    let transport = Arc::new(MockHttpTransport::new());
    transport.push_json(200,json!({
        "choices":[{"message":{"role":"assistant","content":"Clean."},"finish_reason":"stop"}],
        "status":"completed", "output":[{"type":"message","content":[{"type":"output_text","text":"Clean."}]}]
    }));
    let client = TranscriptCleanupClient::new(
        Arc::new(HttpLlmClient::with_transport(transport.clone())),
        builtin_profile(provider).unwrap(),
        model,
        "fake",
        saved,
    );
    let result = client
        .cleanup("Raw", "Rewrite", None, None, &CancelToken::new())
        .await;
    assert_eq!(result.text, "Clean.", "{:?}", result.error);
    let calls = transport.recorded_requests();
    assert_eq!(calls.len(), 1);
    serde_json::from_str(calls[0].body.as_deref().unwrap()).unwrap()
}

#[tokio::test]
async fn outgoing_cleanup_calls_use_the_nearest_supported_control() {
    let plain = cleanup("openai", "gpt-4o", Ultra).await;
    assert!(plain.get("reasoning").is_none());
    assert_eq!(plain["temperature"], 0);
    let off = cleanup("openai", "gpt-6-luna", Off).await;
    assert_eq!(off["reasoning"]["effort"], "none");
    let router = cleanup("openrouter", "some/model", Ultra).await;
    assert_eq!(router["reasoning"]["effort"], "high");
    let gateway = cleanup("opencode_go", "deepseek-v4-pro", Medium).await;
    assert_eq!(gateway["thinking"]["type"], "enabled");
    assert_eq!(gateway["reasoning_effort"], "high");
    assert_eq!(gateway["max_tokens"], 16384);
    let gateway = cleanup("opencode_go", "gpt-5.6-luna", Off).await;
    assert_eq!(gateway["reasoning"]["effort"], "low");
}
