//! Saved webhooks, programs and text filters run by the app itself.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::controller_hooks::{HookItem, HookKind};
use ow_automation::hooks::models::{
    FilterKind, FilterStage, ProgramHookConfig, TextFilterConfig, WebhookConfig,
};
use ow_automation::hooks::programs::{FakeProgramLauncher, ProgramOutput};
use ow_automation::hooks::webhooks::{HttpResponse, MockHttpTransport};
use ow_engine::Transcript;
use serde_json::{Value, json};

struct Fakes {
    h: TestHarness,
    web: Arc<MockHttpTransport>,
    programs: Arc<FakeProgramLauncher>,
}

// Use this test binary as both the saved hook and its helper. The extra
// test filter carries a private directory without changing the app environment.
#[tokio::test]
async fn hook_timeout_stops_the_helper_too() {
    use std::fs::File;
    use std::path::PathBuf;

    let exe = std::env::current_exe().unwrap();
    if let Some(dir) =
        std::env::args().find_map(|arg| arg.strip_prefix("hook-directory=").map(PathBuf::from))
    {
        assert_eq!(
            std::env::var("OPENWHISPER_EVENT_TYPE").unwrap(),
            "program.test"
        );
        if std::env::var_os("OW_HOOK_TEST_HELPER").is_some() {
            let lock = File::create_new(dir.join("helper.lock")).unwrap();
            lock.try_lock().unwrap();
            std::fs::write(dir.join("ready"), []).unwrap();
            std::thread::sleep(Duration::from_secs(15));
            return;
        }
        let mut helper = std::process::Command::new(exe);
        helper
            .args(std::env::args_os().skip(1))
            .env("OW_HOOK_TEST_HELPER", "1");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            helper.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        assert!(helper.status().unwrap().success());
        return;
    }

    let h = build_harness(vec![]);
    let dir = tempfile::tempdir().unwrap();
    let state = h
        .controller
        .save_hook(HookItem::Program(ProgramHookConfig {
            id: String::new(),
            name: "Long-running helper".into(),
            program: exe.to_str().unwrap().into(),
            args: vec![
                "--exact".into(),
                "hook_timeout_stops_the_helper_too".into(),
                format!("hook-directory={}", dir.path().display()),
            ],
            events: vec!["history.saved".into()],
            enabled: false,
            timeout_s: 2,
        }))
        .unwrap();
    let id = &state.programs[0].id;
    let state = h.controller.test_hook(HookKind::Program, id).await.unwrap();
    let result = &state.recent[id][0];
    assert_eq!(result.message, "Timed out after 2 s");
    assert!(dir.path().join("ready").exists(), "helper did not start");
    let probe = File::options()
        .write(true)
        .open(dir.path().join("helper.lock"))
        .unwrap();
    wait_for(|| probe.try_lock().is_ok()).await;
}

fn app() -> Fakes {
    let h = build_harness(vec![]);
    let (web, programs) = (
        Arc::new(MockHttpTransport::new()),
        Arc::new(FakeProgramLauncher::new()),
    );
    h.controller.set_hook_ports(web.clone(), programs.clone());
    Fakes { h, web, programs }
}

fn dictate(f: &Fakes, words: &str) -> Option<String> {
    f.h.speech.push_response(Ok(Transcript {
        text: words.to_owned(),
        ..Default::default()
    }));
    let c = &f.h.controller;
    c.start_dictation().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    c.stop_dictation().unwrap().entry.map(|e| e.text)
}

fn webhook(name: &str, url: &str) -> HookItem {
    HookItem::Webhook(WebhookConfig {
        id: String::new(),
        name: name.to_owned(),
        url: url.to_owned(),
        events: vec!["transcription.completed".to_owned()],
        enabled: true,
    })
}

fn filter(name: &str, stage: FilterStage, url: &str) -> HookItem {
    HookItem::Filter(TextFilterConfig {
        id: String::new(),
        name: name.to_owned(),
        kind: FilterKind::Http,
        stage,
        url: url.to_owned(),
        program: String::new(),
        args: Vec::new(),
        timeout_ms: 1000,
        enabled: true,
    })
}

async fn wait_for(what: impl Fn() -> bool) {
    for _ in 0..200 {
        if what() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out");
}

fn body(raw: &[u8]) -> Value {
    serde_json::from_slice(raw).unwrap()
}

fn reply(status: u16, value: &Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: Default::default(),
        body: value.to_string().into_bytes(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn saved_hooks_get_events_and_one_that_is_down_does_not_block_the_rest() {
    let f = app();
    f.web.set_handler(|request| {
        let status = if request.url.contains("down") {
            503
        } else {
            200
        };
        Ok(reply(status, &json!({})))
    });
    for _ in 0..2 {
        f.programs.push_output(ProgramOutput {
            exit_code: Some(0),
            stdout: Vec::new(),
            elapsed_ms: 1,
            error: None,
        });
    }
    let c = &f.h.controller;
    c.save_hook(webhook("Down", "http://127.0.0.1:9/down"))
        .unwrap();
    c.save_hook(webhook("Up", "http://127.0.0.1:9/up")).unwrap();
    c.save_hook(HookItem::Program(ProgramHookConfig {
        id: String::new(),
        name: "Log".to_owned(),
        program: if cfg!(windows) {
            r"C:\tools\log.exe"
        } else {
            "/usr/bin/log"
        }
        .to_owned(),
        args: Vec::new(),
        events: vec!["history.saved".to_owned()],
        enabled: true,
        timeout_s: 5,
    }))
    .unwrap();
    c.start_hooks();
    tokio::time::sleep(Duration::from_millis(50)).await;

    dictate(&f, "first note");
    dictate(&f, "second note");
    let up = || {
        f.web
            .captured_requests()
            .iter()
            .filter(|r| r.url.ends_with("/up"))
            .map(|r| body(&r.body)["data"]["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    wait_for(|| up().len() == 2 && f.programs.captured_specs().len() == 2).await;
    assert_eq!(up(), ["first note", "second note"]);
    let signed = f.web.captured_requests().iter().all(|r| {
        r.headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("webhook-signature"))
    });
    assert!(signed);

    let state = c.hooks_state();
    let id = &state.webhooks[1].id;
    assert!(state.recent[id][0].ok);
    c.delete_hook(HookKind::Webhook, id).unwrap();
    assert_eq!(c.hooks_state().webhooks.len(), 1);
}

#[test]
fn unencrypted_hook_warning_is_limited_to_valid_public_http_addresses() {
    use ow_automation::hooks::models::hook_needs_https;
    assert!(hook_needs_https(" http://receiver.example/webhook "));
    for url in [
        "https://receiver.example/",
        "http://",
        "http://localhost:8080",
        "http://[::1]/",
        "http://10.2.1.5/",
        "http://desktop.local/",
    ] {
        assert!(!hook_needs_https(url), "{url}");
    }
}

#[tokio::test]
async fn hook_editor_shows_five_newest_results_with_the_event_and_time() {
    let f = app();
    f.web.set_handler(|_| Ok(reply(200, &json!({}))));
    let c = &f.h.controller;
    let state = c
        .save_hook(webhook("Journal", "http://localhost:9/up"))
        .unwrap();
    let id = &state.webhooks[0].id;
    for _ in 0..6 {
        c.test_hook(HookKind::Webhook, id).await.unwrap();
    }
    let state = c.hooks_state();
    assert_eq!(state.recent[id].len(), 5);
    for row in &state.recent[id] {
        assert!(row.ok && !row.at.is_empty());
        assert_eq!(row.event_type.as_deref(), Some("webhook.test"));
    }
}

#[test]
fn filters_change_words_before_and_after_and_can_take_them() {
    let f = app();
    f.web.set_handler(|request| {
        let words = body(&request.body)["text"].as_str().unwrap().to_owned();
        Ok(reply(
            200,
            &if words.contains("secret") {
                json!({ "cancel": true })
            } else if request.url.ends_with("/before") {
                json!({ "text": words.replace("acme", "Acme Inc") })
            } else {
                json!({ "text": format!("{words}!") })
            },
        ))
    });
    let c = &f.h.controller;
    c.save_hook(filter(
        "Names",
        FilterStage::BeforeCleanup,
        "http://127.0.0.1:9/before",
    ))
    .unwrap();
    c.save_hook(filter(
        "Loud",
        FilterStage::AfterCleanup,
        "http://127.0.0.1:9/after",
    ))
    .unwrap();
    assert_eq!(dictate(&f, "call acme").unwrap(), "call Acme Inc!");
    let pasted = f.h.keys.actions().len();
    // Taken words are kept in History and not pasted.
    assert_eq!(dictate(&f, "a secret").unwrap(), "a secret");
    assert_eq!(f.h.keys.actions().len(), pasted);
}

#[test]
fn a_broken_filter_leaves_the_words_alone() {
    let f = app();
    f.web.push_status(500, "oops");
    let c = &f.h.controller;
    c.save_hook(filter(
        "Broken",
        FilterStage::AfterCleanup,
        "http://127.0.0.1:9/x",
    ))
    .unwrap();
    assert_eq!(dictate(&f, "keep me").unwrap(), "keep me");
}

#[test]
fn cancel_interrupts_a_filter_and_does_not_send_words_to_the_next_filter() {
    use ow_automation::hooks::{BoxFuture, HttpRequest, HttpTransport, HttpTransportError};
    use std::sync::mpsc;

    struct SlowFilter(mpsc::Sender<String>);
    impl HttpTransport for SlowFilter {
        fn send(
            &self,
            request: HttpRequest,
        ) -> BoxFuture<'_, Result<HttpResponse, HttpTransportError>> {
            Box::pin(async move {
                self.0.send(request.url.clone()).unwrap();
                if request.url.ends_with("/slow") {
                    tokio::time::sleep(request.timeout).await;
                    return Err(HttpTransportError::Timeout);
                }
                Ok(reply(200, &json!({})))
            })
        }
    }

    for stage in [FilterStage::BeforeCleanup, FilterStage::AfterCleanup] {
        let f = app();
        let c = &f.h.controller;
        let (tx, rx) = mpsc::channel();
        c.set_hook_ports(Arc::new(SlowFilter(tx)), f.programs.clone());
        for name in ["slow", "later"] {
            c.save_hook(filter(name, stage, &format!("http://127.0.0.1:9/{name}")))
                .unwrap();
        }
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| dictate(&f, "do not forward"));
            assert!(
                rx.recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .ends_with("/slow")
            );
            c.cancel_dictation().unwrap();
            assert!(worker.join().unwrap().is_none());
        });
        assert!(rx.try_recv().is_err());
        assert!(f.h.keys.actions().is_empty());
        assert!(c.busy_reasons().is_empty());
        assert!(
            c.event_bus()
                .recent(32, None)
                .iter()
                .all(|e| e.event_type != "filter.failed")
        );

        c.set_hook_ports(f.web.clone(), f.programs.clone());
        f.web.set_handler(|_| Ok(reply(200, &json!({}))));
        assert_eq!(dictate(&f, "next take").as_deref(), Some("next take"));
        assert_eq!(f.web.captured_requests().len(), 2);
    }
}

#[test]
fn bad_hooks_are_refused_and_secrets_stay_out_of_settings() {
    let f = app();
    let c = &f.h.controller;
    assert!(c.save_hook(webhook("Bad", "ftp://example.com")).is_err());
    let state = c
        .save_hook(webhook("Good", "https://example.com/in"))
        .unwrap();
    let id = &state.webhooks[0].id;
    let secret = c.webhook_secret(id, false).unwrap();
    assert_eq!(c.webhook_secret(id, false).unwrap(), secret);
    assert_ne!(c.webhook_secret(id, true).unwrap(), secret);
    let settings = serde_json::to_string(&c.core_settings_snapshot()).unwrap();
    assert!(!settings.contains(&secret));
}
