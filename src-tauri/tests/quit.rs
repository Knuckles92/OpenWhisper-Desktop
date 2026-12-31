//! Headless Quit requests with the ordinary desktop consent bridge and fake devices.
#[allow(dead_code)]
mod common;

use common::{TestHarness, build_harness};
use ow_core::DictationState;
use std::future::Future;
use std::pin::Pin;

type PendingQuit<'a> = Pin<Box<dyn Future<Output = Result<bool, String>> + 'a>>;

async fn pending_quit(h: &TestHarness) -> (PendingQuit<'_>, String) {
    pending_quit_for(h, "a recording").await
}

async fn pending_quit_for<'a>(h: &'a TestHarness, reason: &str) -> (PendingQuit<'a>, String) {
    let mut quit = Box::pin(h.controller.reserve_user_quit());
    tokio::select! {
        biased;
        result = &mut quit => panic!("expected a decision, got {result:?}"),
        () = std::future::ready(()) => {}
    }
    let events = h.emitter.events();
    let (_, prompt) = events
        .iter()
        .rev()
        .find(|(name, _)| name == "consent:request")
        .unwrap();
    assert_eq!(prompt["kind"], "quit_busy");
    assert_eq!(prompt["title"], "Quit RustyWhisper?");
    assert_eq!(prompt["destination"], reason);
    if reason.contains("edits") {
        assert!(prompt["detail"].as_str().unwrap().contains("discard"));
    }
    assert_eq!(prompt["denyLabel"], "Keep working");
    assert_eq!(prompt["allowLabel"], "Quit anyway");
    (quit, prompt["requestId"].as_str().unwrap().into())
}

#[tokio::test]
async fn unsaved_review_survives_declined_quit_and_cannot_be_replaced_by_a_shortcut() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.set_walkthrough_review_dirty(true);
    let (quit, request) = pending_quit_for(&h, "unsaved Walkthrough edits").await;
    assert!(ctrl.respond_consent(&request, false).ok);
    assert!(!quit.await.unwrap());
    assert!(ctrl.start_walkthrough("New guide".into()).is_err());
    assert_eq!(
        ctrl.prepare_desktop_update()["reason"],
        "RustyWhisper is in use on this computer"
    );
    let (quit, request) = pending_quit_for(&h, "unsaved Walkthrough edits").await;
    ctrl.set_walkthrough_review_dirty(false);
    ctrl.set_walkthrough_review_dirty(true);
    assert!(ctrl.respond_consent(&request, true).ok);
    assert!(quit.await.unwrap_err().contains("Work changed"));
    assert!(!ctrl.is_shutting_down());
    ctrl.set_walkthrough_review_dirty(false);
    assert!(ctrl.reserve_user_quit().await.unwrap());
    assert!(ctrl.shutdown().aborted_error.is_none());
}

#[tokio::test]
async fn quit_can_cover_both_a_draft_and_a_recording_in_one_decision() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.set_walkthrough_review_dirty(true);
    ctrl.start_dictation().unwrap();
    let (quit, request) = pending_quit_for(&h, "a recording, unsaved Walkthrough edits").await;
    assert!(ctrl.respond_consent(&request, true).ok);
    assert!(quit.await.unwrap());
    assert!(ctrl.shutdown().aborted_error.is_none());
}

#[tokio::test]
async fn quit_requires_a_fresh_confirmation_and_declining_keeps_the_recording() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.start_dictation().unwrap();
    let (quit, request) = pending_quit(&h).await;
    assert!(!ctrl.reserve_user_quit().await.unwrap());
    assert_eq!(ctrl.desktop_consent_gate().pending_count(), 1);
    assert!(ctrl.respond_consent(&request, false).ok);
    assert!(!quit.await.unwrap());
    assert!(!ctrl.respond_consent(&request, true).ok);
    assert!(!ctrl.is_shutting_down());
    assert!(!ctrl.root_cancel_token().is_canceled());
    assert_eq!(ctrl.get_dictation_state(), DictationState::Recording);

    let (quit, next) = pending_quit(&h).await;
    assert_ne!(next, request);
    assert!(ctrl.respond_consent(&next, true).ok);
    assert!(quit.await.unwrap());
    assert!(ctrl.is_shutting_down());
    assert!(ctrl.shutdown().aborted_error.is_none());
    assert!(ctrl.root_cancel_token().is_canceled());
}

#[tokio::test]
async fn abandoning_quit_or_approving_a_replaced_take_cannot_cancel_a_new_recording() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.start_dictation().unwrap();
    let (quit, request) = pending_quit(&h).await;
    drop(quit);
    assert!(!ctrl.respond_consent(&request, true).ok);
    assert_eq!(ctrl.desktop_consent_gate().pending_count(), 0);
    let (quit, request) = pending_quit(&h).await;
    ctrl.cancel_dictation().unwrap();
    ctrl.start_dictation().unwrap();
    assert!(ctrl.respond_consent(&request, true).ok);
    assert!(quit.await.unwrap_err().contains("Work changed"));
    assert!(!ctrl.is_shutting_down());
    assert_eq!(ctrl.get_dictation_state(), DictationState::Recording);
    ctrl.cancel_dictation().unwrap();
}

#[tokio::test]
async fn failed_quit_prompt_never_stops_capture() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    ctrl.start_dictation().unwrap();
    let (quit, request) = pending_quit(&h).await;
    ctrl.desktop_consent_gate().cancel_all();
    assert!(quit.await.is_err());
    assert!(!ctrl.respond_consent(&request, true).ok);
    assert!(!ctrl.is_shutting_down());
    assert_eq!(ctrl.get_dictation_state(), DictationState::Recording);
    ctrl.cancel_dictation().unwrap();
}

#[tokio::test]
async fn idle_quit_reserves_shutdown_before_any_new_capture_can_start() {
    let h = build_harness(vec![]);
    let ctrl = &h.controller;
    assert!(ctrl.reserve_user_quit().await.unwrap());
    assert!(ctrl.start_dictation().is_err());
    assert!(ctrl.start_meeting("Too late".into(), false).await.is_err());
    assert!(!ctrl.adopt_existing_models("unused").warnings.is_empty());
    assert!(
        !h.emitter
            .events()
            .iter()
            .any(|(name, _)| name == "consent:request")
    );
    assert!(ctrl.shutdown().aborted_error.is_none());
}

#[tokio::test]
async fn quit_waits_for_the_gap_between_walkthrough_capture_and_publication() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    let h = build_harness(vec![]);
    let ctrl = Arc::new(h.controller);
    let (transcribing, started) = mpsc::channel();
    let (finish, wait) = mpsc::channel();
    let wait = Mutex::new(Some(wait));
    h.speech.set_responder(move |_, _| {
        if let Some(rx) = wait.lock().unwrap().take() {
            transcribing.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        Ok(ow_engine::Transcript {
            text: "Saved guide".into(),
            ..Default::default()
        })
    });
    let id = ctrl.start_walkthrough("Guide".into()).unwrap().id;
    std::thread::sleep(Duration::from_millis(120));
    let worker = {
        let ctrl = Arc::clone(&ctrl);
        std::thread::spawn(move || ctrl.stop_walkthrough(&id))
    };
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    let result = ctrl.reserve_user_quit().await;
    finish.send(()).unwrap();
    assert_eq!(worker.join().unwrap().unwrap().unwrap().status, "ready");
    assert!(result.unwrap_err().contains("Walkthrough"));
    assert!(!ctrl.is_shutting_down());
    assert!(ctrl.reserve_user_quit().await.unwrap());
    assert!(ctrl.shutdown().aborted_error.is_none());
}
