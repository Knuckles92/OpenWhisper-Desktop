use std::sync::Arc;

use ow_ai::CancelToken;
use ow_ai::llm::client::{HttpLlmClient, MockHttpTransport, TextLlmClient};
use ow_ai::llm::endpoints::{self, TextEndpointEdit};
use ow_ai::llm::profiles::LlmProtocol;
use ow_core::AppSettings;
use serde_json::json;

fn settings_from(saved: serde_json::Value) -> AppSettings {
    serde_json::from_value(saved).unwrap()
}

#[tokio::test]
async fn detects_only_recognized_local_signatures() {
    let scenarios = [
        ("localai", vec![(200, json!({"endpoints": []}))]),
        (
            "ollama",
            vec![(404, json!(null)), (200, json!("Ollama is running"))],
        ),
        (
            "llama_cpp",
            vec![
                (404, json!(null)),
                (404, json!(null)),
                (401, json!({"error":{"message":"Invalid API Key"}})),
            ],
        ),
        (
            "vllm",
            vec![
                (404, json!(null)),
                (404, json!(null)),
                (404, json!(null)),
                (200, json!({"version":"0.3"})),
                (200, json!({"data":[{"owned_by":"vllm"}]})),
            ],
        ),
        (
            "lm_studio",
            vec![
                (404, json!(null)),
                (404, json!(null)),
                (404, json!(null)),
                (404, json!(null)),
                (404, json!(null)),
                (200, json!({"models":[]})),
            ],
        ),
        ("", vec![(200, json!("<html>other server</html>")); 6]),
    ];
    for (expected, replies) in scenarios {
        let server = Arc::new(MockHttpTransport::new());
        for (status, body) in replies {
            server.push_json(status, body);
        }
        let client = HttpLlmClient::with_transport(server.clone());
        let kind = client
            .identify_local_server("http://[::1]:4567/v1", &CancelToken::new())
            .await;
        assert_eq!(kind.unwrap_or_default(), expected);
        let requests = server.recorded_requests();
        assert_eq!(
            requests[0].url,
            "http://[::1]:4567/.well-known/localai.json"
        );
        assert!(requests.iter().all(|request| request.method == "GET"
            && request.headers.is_empty()
            && request.body.is_none()
            && request.timeout_s == Some(0.6)));
    }
}

#[tokio::test]
async fn explicit_discovery_limits_hosts_deduplicates_and_prefers_saved_port() {
    let settings = settings_from(json!({
        "ollama_base_url": "http://127.0.0.1:4567/v1",
        "ollama_api_key_env": "MY_LOCAL_SECRET",
        "vllm_base_url": "http://127.0.0.1:4567/v1",
        "lm_studio_base_url": "https://outside.invalid/v1",
        "llama_cpp_base_url": "http://secret@localhost:4568/v1",
        "localai_base_url": "http://localhost:4569/v1?api_key=secret",
    }));
    let server = Arc::new(MockHttpTransport::new());
    let client = HttpLlmClient::with_transport(server.clone());
    for _ in 0..6 {
        server.push_json(200, json!({"endpoints":[]}));
    }
    let found = endpoints::detect(&settings, &client, &CancelToken::new()).await;
    assert_eq!(found.len(), 1);
    assert_eq!(found["localai"], "http://127.0.0.1:4567/v1");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 6);
    assert!(requests.iter().all(|request| request.headers.is_empty()
        && !request.url.contains("outside")
        && !request.url.contains("secret")
        && !request.url.contains("4568")
        && !request.url.contains("4569")));
}

#[test]
fn edits_refuse_credential_urls_unknown_ids_and_changing_a_preset_protocol() {
    let mut settings = AppSettings::default();
    let mut edit = TextEndpointEdit {
        id: None,
        name: "Ollama".into(),
        base_url: String::new(),
        api_key_env: String::new(),
        protocol: LlmProtocol::Chat,
    };
    for url in [
        "http://user:password@localhost:7888/v1",
        "http://localhost:7888/v1?key=s",
        "https://example.com/v1#token",
        "file:///config",
    ] {
        edit.base_url = url.into();
        assert!(endpoints::save(&mut settings, &edit).is_err());
    }
    edit.base_url = "http://localhost:1234".into();
    for id in ["custom_stale", "openai", ""] {
        edit.id = Some(id.into());
        assert!(endpoints::save(&mut settings, &edit).is_err());
    }
    edit.id = Some("ollama".into());
    edit.protocol = LlmProtocol::Responses;
    assert!(endpoints::save(&mut settings, &edit).is_err());
    assert!(endpoints::delete(&mut settings, "ollama").is_err());
    assert_eq!(settings, AppSettings::default());
}
