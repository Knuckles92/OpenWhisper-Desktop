//! Call detection through the controller, with fake audio sessions and an explicit clock.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::build_harness;
use openwhisper_app_lib::call_watch::CallCard;
use openwhisper_app_lib::controller::AppController;
use ow_meeting::calls::{AudioActivity, AudioApp};
use serde_json::json;

#[derive(Default)]
struct FakeAudio(Mutex<Vec<&'static str>>);

impl FakeAudio {
    fn set(&self, apps: &[&'static str]) {
        *self.0.lock().unwrap() = apps.to_vec();
    }
}

impl AudioActivity for FakeAudio {
    fn microphone_apps(&self) -> Result<Vec<AudioApp>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|id| AudioApp {
                id: (*id).to_owned(),
                name: String::new(),
            })
            .collect())
    }
    fn playing_apps(&self) -> Result<Vec<AudioApp>, String> {
        Ok(Vec::new())
    }
    fn window_titles(&self, _: &str) -> Vec<String> {
        Vec::new()
    }
}

fn run(c: &Arc<AppController>, clock: &mut f64, seconds: u32) {
    for _ in 0..seconds {
        *clock += 1.0;
        c.step_calls(*clock);
    }
}

async fn until(what: &str, test: impl Fn() -> bool) {
    for _ in 0..400 {
        if test() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting: {what}");
}

fn set(c: &AppController, patch: serde_json::Value) {
    c.patch_core_settings(patch.as_object().unwrap())
        .expect("save setting");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_call_is_recorded_and_stops_when_the_call_ends() {
    let h = build_harness(vec![]);
    let audio = Arc::new(FakeAudio::default());
    let c = Arc::new(h.controller);
    c.calls.set_audio(audio.clone());
    set(
        &c,
        json!({"meeting_call_auto_stop": true, "meeting_check_in_minutes": 30}),
    );
    let mut clock = 0.0;

    audio.set(&["Zoom.exe"]);
    run(&c, &mut clock, 4);
    assert!(
        matches!(c.call_card(), Some(CallCard::Offer { ref app, .. }) if app == "Zoom"),
        "{:?}",
        c.call_card()
    );
    c.answer_call_card("start").unwrap();
    assert!(c.call_card().is_none());
    until("meeting starts", || c.meeting_engine().is_active()).await;
    let meeting = &c.list_meetings().unwrap()[0];
    assert_eq!(meeting.title, "Zoom call");

    // A long meeting asks once per interval.
    run(&c, &mut clock, 30 * 60 + 2);
    assert_eq!(c.call_card(), Some(CallCard::CheckIn { minutes: 30 }));
    c.answer_call_card("close").unwrap();
    assert!(c.meeting_engine().is_active());

    audio.set(&[]);
    run(&c, &mut clock, 5);
    assert!(matches!(c.call_card(), Some(CallCard::Ending { .. })));
    // The countdown cannot be dismissed by accident.
    c.answer_call_card("timeout").unwrap();
    assert!(matches!(c.call_card(), Some(CallCard::Ending { .. })));
    run(&c, &mut clock, 31);
    until("meeting stops", || !c.meeting_engine().is_active()).await;
    assert!(c.call_card().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_from_the_card_are_saved_and_apply_to_the_next_call() {
    let h = build_harness(vec![]);
    let audio = Arc::new(FakeAudio::default());
    let c = Arc::new(h.controller);
    c.calls.set_audio(audio.clone());
    let mut clock = 0.0;

    audio.set(&["Discord.exe"]);
    run(&c, &mut clock, 4);
    c.answer_call_card("dont_offer").unwrap();
    assert!(!c.meeting_engine().is_active());
    let rule = |key: &str| {
        c.list_call_apps()
            .into_iter()
            .find(|r| r.key == key)
            .map(|r| r.policy)
    };
    assert_eq!(rule("com.hnc.Discord").as_deref(), Some("dont_offer"));
    audio.set(&[]);
    run(&c, &mut clock, 61);
    audio.set(&["Discord.exe"]);
    run(&c, &mut clock, 10);
    assert!(c.call_card().is_none());

    c.set_call_app_rule("us.zoom.xos", "always_record").unwrap();
    assert!(c.set_call_app_rule("us.zoom.xos", "sometimes").is_err());
    audio.set(&["Zoom.exe"]);
    run(&c, &mut clock, 4);
    until("recording starts by itself", || {
        matches!(c.call_card(), Some(CallCard::Started { .. }))
    })
    .await;
    c.answer_call_card("stop").unwrap();
    until("recording stops", || !c.meeting_engine().is_active()).await;
}
