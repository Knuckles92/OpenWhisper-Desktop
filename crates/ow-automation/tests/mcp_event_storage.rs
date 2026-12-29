//! Durable event registration, rollback and cancellation against local fixtures.
use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use ow_automation::hooks::{
    BoxFuture, BusEvent, HttpRequest, HttpResponse, HttpTransport, HttpTransportError,
    InMemorySecretStore, MockHttpTransport, ReqwestHttpTransport, SecretStore, new_secret,
    verify_signature,
};
use ow_automation::mcp::{
    ERR_RESOURCE_EXHAUSTED, MCP_EVENTS_PRINCIPAL, MapHostResolver, McpEventsManager, ORIGIN_LOCAL,
    ORIGIN_TAILSCALE, mcp_event_secret_name, profile_event_secret_name, subscription_id,
};
use ow_core::AppSettings;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const URL: &str = "https://callback.example.test/post";

fn settings() -> AppSettings {
    let mut settings = AppSettings::default();
    settings.automation.mcp_enabled = true;
    settings.automation.mcp_events_enabled = true;
    settings.automation.api_live_events = true;
    settings
}

fn request(url: &str, secret: &str) -> Value {
    json!({
        "name":"history.saved",
        "delivery":{"mode":"webhook", "url":url, "secret":secret}
    })
}

fn event() -> BusEvent {
    BusEvent {
        id: "evt".into(),
        seq: 1,
        v: 1,
        event_type: "history.saved".into(),
        time: "2026-01-01T00:00:00.000Z".into(),
        data: json!({"record_id":"record-id"}),
        app_event: None,
        entry_ids: vec![],
    }
}

fn reply(request: &HttpRequest) -> HttpResponse {
    let payload: Value = serde_json::from_slice(&request.body).unwrap();
    HttpResponse {
        status: 200,
        headers: BTreeMap::new(),
        body: serde_json::to_vec(&json!({"challenge":payload["challenge"]})).unwrap(),
    }
}

fn manager(
    path: &Path,
    secrets: &Arc<InMemorySecretStore>,
    transport: &Arc<MockHttpTransport>,
) -> McpEventsManager {
    transport.set_handler(|request| Ok(reply(request)));
    let mut resolver = MapHostResolver::new();
    resolver.insert(
        "callback.example.test",
        vec!["93.184.215.14".parse().unwrap()],
    );
    McpEventsManager::new(transport.clone(), secrets.clone(), Arc::new(resolver))
        .with_profile(path.to_owned())
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn reload_and_clear_are_durable_without_exporting_signing_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("profile/mcp_event_subscriptions.json");
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let settings = settings();
    let secret = new_secret();
    let params = request(URL, &secret);
    let first = manager(&path, &keys, &transport);
    let sub = first
        .subscribe(&params, &settings, ORIGIN_LOCAL)
        .await
        .unwrap();
    let key = profile_event_secret_name(&path, sub["id"].as_str().unwrap());
    drop(first);
    let profile = read_json(&path);
    assert_eq!(profile["version"], 1);
    let record = &profile["subscriptions"][0];
    assert_eq!(record["refresh_before"], sub["refreshBefore"]);
    assert_eq!(record["origin"], ORIGIN_LOCAL);
    assert_eq!(record.as_object().unwrap().len(), 7);
    assert!(!profile.to_string().contains(&secret));

    let second = manager(&path, &keys, &transport);
    assert_eq!(second.subscription_count(), 1);
    assert_eq!(second.deliver_event(&event(), &settings).await, (1, 0));
    let refreshed = second
        .subscribe(&params, &settings, ORIGIN_LOCAL)
        .await
        .unwrap();
    assert!(refreshed["deliveryStatus"]["lastDeliveryAt"].is_string());
    assert_eq!(
        read_json(&path)["subscriptions"][0]["created_at"],
        record["created_at"]
    );
    second.unsubscribe(&params, &settings).unwrap();
    assert_eq!(manager(&path, &keys, &transport).subscription_count(), 0);
    assert_eq!(keys.get_secret(&key).unwrap(), None);
    second
        .subscribe(&params, &settings, ORIGIN_LOCAL)
        .await
        .unwrap();
    assert_eq!(second.try_clear_subscriptions().unwrap(), 1);
    assert_eq!(second.try_clear_subscriptions().unwrap(), 0);
    assert_eq!(keys.get_secret(&key).unwrap(), None);
    assert_eq!(manager(&path, &keys, &transport).subscription_count(), 0);
    assert_eq!(read_json(&path)["subscriptions"], json!([]));
}

#[tokio::test]
async fn same_callback_in_two_profiles_has_independent_keys_and_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let settings = settings();
    let a = tmp.path().join("profile-a/events.json");
    let b = tmp.path().join("profile-b/events.json");
    let first = manager(&a, &keys, &transport);
    let second = manager(&b, &keys, &transport);
    let secret = new_secret();
    let first_sub = first
        .subscribe(&request(URL, &secret), &settings, ORIGIN_LOCAL)
        .await
        .unwrap();
    let second_sub = second
        .subscribe(&request(URL, &new_secret()), &settings, ORIGIN_LOCAL)
        .await
        .unwrap();
    assert_eq!(first_sub["id"], second_sub["id"]);
    let id = first_sub["id"].as_str().unwrap();
    let original = mcp_event_secret_name(id);
    keys.set_secret(&original, "other-installation").unwrap();
    assert_eq!(second.try_clear_subscriptions().unwrap(), 1);
    assert_eq!(
        keys.get_secret(&profile_event_secret_name(&b, id)).unwrap(),
        None
    );
    assert_eq!(
        keys.get_secret(&profile_event_secret_name(&a, id)).unwrap(),
        Some(secret)
    );
    assert_eq!(
        keys.get_secret(&original).unwrap().as_deref(),
        Some("other-installation")
    );
    assert_eq!(
        manager(&a, &keys, &transport)
            .deliver_event(&event(), &settings)
            .await,
        (1, 0)
    );
}

#[tokio::test]
async fn storage_failure_preserves_active_credential_rotation_and_membership() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("profile/events.json");
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let manager = manager(&path, &keys, &transport);
    let settings = settings();
    let original = new_secret();
    let current = new_secret();
    let rejected = new_secret();
    for secret in [&original, &current, &current] {
        manager
            .subscribe(&request(URL, secret), &settings, ORIGIN_LOCAL)
            .await
            .unwrap();
    }
    let disk = read_json(&path);
    let id = disk["subscriptions"][0]["id"].as_str().unwrap();
    let key = profile_event_secret_name(&path, id);
    let dir = path.parent().unwrap();
    fs::rename(dir, tmp.path().join("saved")).unwrap();
    fs::write(dir, b"blocks creating the profile folder").unwrap();
    let params = request(URL, &rejected);
    assert_eq!(
        manager
            .subscribe(&params, &settings, ORIGIN_LOCAL)
            .await
            .unwrap_err()
            .code,
        -32603
    );
    assert!(manager.try_clear_subscriptions().is_err());
    assert!(manager.unsubscribe(&params, &settings).is_err());
    assert_eq!(manager.subscription_count(), 1);
    assert_eq!(
        keys.get_secret(&key).unwrap().as_deref(),
        Some(current.as_str())
    );
    assert_eq!(manager.deliver_event(&event(), &settings).await, (1, 0));
    let sent = transport.captured_requests().pop().unwrap();
    for (secret, valid) in [(&original, true), (&current, true), (&rejected, false)] {
        assert_eq!(
            verify_signature(secret, &sent.headers, &sent.body, 300, None),
            valid
        );
    }
    let other = "https://callback.example.test/other";
    assert!(
        manager
            .subscribe(&request(other, &rejected), &settings, ORIGIN_LOCAL)
            .await
            .is_err()
    );
    let other_id = subscription_id(MCP_EVENTS_PRINCIPAL, other, "history.saved", &json!({}));
    assert_eq!(
        keys.get_secret(&profile_event_secret_name(&path, &other_id))
            .unwrap(),
        None
    );
    assert_eq!(manager.subscription_count(), 1);
    assert_eq!(read_json(&tmp.path().join("saved/events.json")), disk);
}

#[tokio::test]
async fn rejected_profiles_cannot_change_callback_scope_or_retarget_a_credential() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("events.json");
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let mut settings = settings();
    let id = subscription_id(MCP_EVENTS_PRINCIPAL, URL, "history.saved", &json!({}));
    let expiration = Utc::now() + chrono::Duration::minutes(30);
    let record = json!({
        "id":id, "name":"history.saved", "url":URL, "arguments":{},
        "refresh_before":expiration.to_rfc3339_opts(SecondsFormat::Secs, true)
    });
    keys.set_secret(&profile_event_secret_name(&path, &id), &new_secret())
        .unwrap();
    let mut records = Vec::new();
    for (field, value) in [
        ("url", json!("https://other.example.test")),
        ("url", json!("http://10.0.0.1")),
        ("name", json!("private.event")),
        ("id", json!("sub_bad")),
        ("arguments", json!({"action_id":"a"})),
        ("refresh_before", json!("2000-01-01T00:00:00Z")),
    ] {
        let mut invalid = record.clone();
        invalid[field] = value;
        invalid["origin"] = json!(ORIGIN_LOCAL);
        records.push(invalid);
    }
    records.push(record);
    fs::write(
        &path,
        json!({"version":1,"subscriptions":records}).to_string(),
    )
    .unwrap();
    let restored = manager(&path, &keys, &transport);
    assert_eq!(restored.subscription_count(), 1);
    assert_eq!(restored.deliver_event(&event(), &settings).await, (0, 0));
    settings.automation.mcp_tailscale_enabled = true;
    assert_eq!(restored.deliver_event(&event(), &settings).await, (1, 0));
    fs::write(
        &path,
        json!([{
            "id":id, "name":"history.saved", "url":URL, "arguments":{},
            "origin":ORIGIN_LOCAL, "refresh_before_unix":expiration.timestamp()
        }])
        .to_string(),
    )
    .unwrap();
    assert_eq!(manager(&path, &keys, &transport).subscription_count(), 1);
}

#[test]
fn startup_expiry_prunes_only_validated_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("events.json");
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let id = subscription_id(MCP_EVENTS_PRINCIPAL, URL, "history.saved", &json!({}));
    let trusted_key = profile_event_secret_name(&path, &id);
    let other_key = profile_event_secret_name(&path, "sub_untrusted");
    for key in [&trusted_key, &other_key] {
        keys.set_secret(key, &new_secret()).unwrap();
    }
    let records: Vec<_> = [id.as_str(), "sub_untrusted"]
        .into_iter()
        .map(|id| {
            json!({
                "id":id, "name":"history.saved", "url":URL, "arguments":{},
                "refresh_before":"2000-01-01T00:00:00Z"
            })
        })
        .collect();
    fs::write(
        &path,
        json!({"version":1,"subscriptions":records}).to_string(),
    )
    .unwrap();
    assert_eq!(manager(&path, &keys, &transport).subscription_count(), 0);
    assert_eq!(read_json(&path)["subscriptions"], json!([]));
    assert!(keys.get_secret(&trusted_key).unwrap().is_none());
    assert!(keys.get_secret(&other_key).unwrap().is_some());
}

#[tokio::test]
async fn clear_interrupts_retry_after_without_waiting_for_the_retry_timer() {
    let tmp = tempfile::tempdir().unwrap();
    let keys = Arc::new(InMemorySecretStore::new());
    let transport = Arc::new(MockHttpTransport::new());
    let manager = Arc::new(manager(&tmp.path().join("events.json"), &keys, &transport));
    manager
        .subscribe(&request(URL, &new_secret()), &settings(), ORIGIN_LOCAL)
        .await
        .unwrap();
    transport.clear_requests();
    let attempted = Arc::new(tokio::sync::Notify::new());
    let signal = attempted.clone();
    transport.set_handler(move |req| {
        let mut response = reply(req);
        response.status = 429;
        response.headers.insert("retry-after".into(), "300".into());
        signal.notify_one();
        Ok(response)
    });
    let pending = Arc::clone(&manager);
    let job = tokio::spawn(async move { pending.deliver_event(&event(), &settings()).await });
    tokio::time::timeout(Duration::from_secs(2), attempted.notified())
        .await
        .unwrap();
    assert_eq!(manager.try_clear_subscriptions().unwrap(), 1);
    let counts = tokio::time::timeout(Duration::from_secs(2), job)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(counts, (0, 0));
    assert_eq!(transport.captured_requests().len(), 1);
}

#[tokio::test]
async fn concurrent_verifications_competing_for_the_last_slot_recheck_the_cap() {
    struct Challenge(tokio::sync::Barrier);
    impl HttpTransport for Challenge {
        fn send(
            &self,
            req: HttpRequest,
        ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
            Box::pin(async move {
                self.0.wait().await;
                Ok(reply(&req))
            })
        }
    }
    let keys = Arc::new(InMemorySecretStore::new());
    let events = McpEventsManager::new(
        Arc::new(Challenge(tokio::sync::Barrier::new(2))),
        keys.clone(),
        Arc::new(MapHostResolver::new()),
    )
    .with_max_subscriptions(1);
    let settings = settings();
    let first = request(URL, &new_secret());
    let second = request(&format!("{URL}/second"), &new_secret());
    let (a, b) = tokio::join!(
        events.subscribe(&first, &settings, ORIGIN_LOCAL),
        events.subscribe(&second, &settings, ORIGIN_LOCAL)
    );
    assert_eq!(events.subscription_count(), 1);
    let (err, rejected) = match (a, b) {
        (Ok(_), Err(error)) => (error, second),
        (Err(error), Ok(_)) => (error, first),
        _ => panic!("exactly one subscription should be accepted"),
    };
    assert_eq!(err.code, ERR_RESOURCE_EXHAUSTED);
    let id = subscription_id(
        MCP_EVENTS_PRINCIPAL,
        rejected["delivery"]["url"].as_str().unwrap(),
        "history.saved",
        &json!({}),
    );
    assert_eq!(keys.get_secret(&mcp_event_secret_name(&id)).unwrap(), None);
}

#[tokio::test]
async fn peer_callbacks_use_the_checked_address_and_recheck_permissions_on_retry() {
    #[derive(Default)]
    struct Peer(Mutex<Vec<IpAddr>>);
    impl HttpTransport for Peer {
        fn send(&self, _: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
            panic!("peer callback must use the checked address");
        }
        fn send_to_checked_ip(
            &self,
            req: HttpRequest,
            ip: IpAddr,
        ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
            Box::pin(async move {
                let mut addresses = self.0.lock().unwrap();
                addresses.push(ip);
                assert!(req.bypass_proxy && !req.follow_redirects);
                assert!(req.headers.contains_key("X-MCP-Subscription-Id"));
                let mut response = reply(&req);
                if addresses.len() > 1 {
                    response.status = 503;
                }
                Ok(response)
            })
        }
    }
    let transport = Arc::new(Peer::default());
    let gate = transport.clone();
    let mut resolver = MapHostResolver::new();
    let ip = IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14));
    resolver.insert("callback.example.test", vec![ip]);
    let events = McpEventsManager::new(
        transport.clone(),
        Arc::new(InMemorySecretStore::new()),
        Arc::new(resolver),
    )
    .with_retry_delays(vec![Duration::ZERO])
    .with_delivery_gate(Arc::new(move |origin| {
        origin == ORIGIN_TAILSCALE && gate.0.lock().unwrap().len() < 2
    }));
    let mut settings = settings();
    settings.automation.mcp_tailscale_enabled = true;
    events
        .subscribe(&request(URL, &new_secret()), &settings, ORIGIN_TAILSCALE)
        .await
        .unwrap();
    assert_eq!(events.deliver_event(&event(), &settings).await, (0, 0));
    assert_eq!(*transport.0.lock().unwrap(), vec![ip, ip]);
}

#[tokio::test]
async fn checked_address_transport_preserves_the_host_without_a_second_lookup_or_redirect() {
    let server = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = server.local_addr().unwrap();
    let reading = tokio::spawn(async move {
        let (mut conn, _) = server.accept().await.unwrap();
        let mut raw = vec![0; 8192];
        let len = conn.read(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw[..len]).to_lowercase();
        assert!(text.contains(&format!("host: without-dns.invalid:{}", addr.port())));
        conn.write_all(b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    let request = HttpRequest {
        method: "POST".into(),
        url: format!("http://without-dns.invalid:{}/events", addr.port()),
        headers: BTreeMap::new(),
        body: vec![],
        timeout: Duration::from_secs(3),
        follow_redirects: false,
        bypass_proxy: true,
        max_response_bytes: 0,
    };
    let response = ReqwestHttpTransport::new()
        .send_to_checked_ip(request, addr.ip())
        .await
        .unwrap();
    assert_eq!(response.status, 302);
    reading.await.unwrap();
}
