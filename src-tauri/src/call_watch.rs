//! Runs call detection: polls the audio apps, starts and stops meetings, and drives the call card.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ow_core::{AppSettings, MeetingState};
use ow_meeting::calls::{
    AudioActivity, AudioApp, CONFIGURABLE_PROVIDERS, CallCandidate, CallEvent, CallRules,
    CallWatcher, OFFER_TIMEOUT_S, catalog::canonical_app_id,
};
use ow_platform::audio_activity::{Direction, audio_users, window_titles};
use serde::Serialize;
use serde_json::json;
use tracing::warn;

use crate::controller::{AppController, ControllerError, ControllerResult};
use crate::hotkeys_runtime::spawn_async;

/// Reads the operating system's audio sessions.
pub struct OsAudioActivity;

fn apps(direction: Direction) -> Result<Vec<AudioApp>, String> {
    Ok(audio_users(direction)?
        .into_iter()
        .map(|u| AudioApp {
            id: u.id,
            name: u.name,
        })
        .collect())
}

impl AudioActivity for OsAudioActivity {
    fn microphone_apps(&self) -> Result<Vec<AudioApp>, String> {
        apps(Direction::Capture)
    }

    fn playing_apps(&self) -> Result<Vec<AudioApp>, String> {
        apps(Direction::Playback)
    }

    fn window_titles(&self, canonical_id: &str) -> Vec<String> {
        window_titles(&|exe| canonical_app_id(exe) == Some(canonical_id))
    }
}

/// What the small call window shows. Mirrors `CallCard` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum CallCard {
    Offer {
        id: u64,
        headline: String,
        /// The meeting's own name, when its window shows one.
        meeting: Option<String>,
        app: String,
        can_always_record: bool,
        seconds: u32,
    },
    /// A meeting started by itself.
    Started { app: String },
    /// The call ended and the meeting stops in `seconds`.
    Ending { app: String, seconds: u32 },
    /// The meeting has been recording for a while.
    CheckIn { minutes: u32 },
}

/// A call app or site and its rule. Mirrors `CallAppRule` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CallAppRule {
    pub key: String,
    pub label: String,
    /// `default`, `ask`, `always_record` or `dont_offer`.
    pub policy: String,
}

struct State {
    watcher: CallWatcher,
    card: Option<CallCard>,
    /// The call the next meeting is for, and whether it starts by itself.
    starting: Option<(CallCandidate, bool)>,
    recorded_s: f64,
    checked_in_at_s: f64,
    last_step_s: f64,
}

pub struct CallWatch {
    audio: Mutex<Arc<dyn AudioActivity>>,
    clock: Instant,
    state: Mutex<State>,
}

impl CallWatch {
    #[must_use]
    pub fn new(audio: Arc<dyn AudioActivity>) -> Self {
        Self {
            audio: Mutex::new(audio),
            clock: Instant::now(),
            state: Mutex::new(State {
                watcher: CallWatcher::default(),
                card: None,
                starting: None,
                recorded_s: 0.0,
                checked_in_at_s: 0.0,
                last_step_s: 0.0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn audio(&self) -> Arc<dyn AudioActivity> {
        Arc::clone(
            &self
                .audio
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Use other audio sessions (for deterministic tests).
    pub fn set_audio(&self, audio: Arc<dyn AudioActivity>) {
        *self
            .audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = audio;
    }

    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }
}

fn rules(settings: &AppSettings) -> CallRules {
    let m = &settings.meetings;
    CallRules::from_settings(
        &m.meeting_call_detection_policy,
        &m.meeting_call_detection_apps,
        m.meeting_call_auto_stop,
    )
}

impl AppController {
    /// Watch for calls until the app quits. Called once by desktop startup, never in tests.
    pub fn start_call_watch(self: &Arc<Self>) {
        let ctrl = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("ow-call-watch".to_owned())
            .spawn(move || {
                while !ctrl.is_shutting_down() {
                    std::thread::sleep(Duration::from_secs(1));
                    ctrl.step_calls(ctrl.calls.now());
                }
            });
        if let Err(err) = spawned {
            warn!("Call detection could not start: {err}");
        }
    }

    /// One look at the audio apps, `now` seconds after start.
    pub fn step_calls(self: &Arc<Self>, now: f64) {
        let settings = self.core_settings_snapshot();
        let in_meeting = self.meetings.engine.is_active();
        let audio = self.calls.audio();
        let events =
            self.calls
                .lock()
                .watcher
                .step(now, &rules(&settings), in_meeting, audio.as_ref());
        for event in events {
            self.on_call_event(event);
        }
        self.check_in(now, in_meeting, settings.meetings.meeting_check_in_minutes);
    }

    fn on_call_event(self: &Arc<Self>, event: CallEvent) {
        match event {
            CallEvent::Offer { id, call } => {
                let (_, label) = call.provider();
                self.show_call_card(Some(CallCard::Offer {
                    id,
                    headline: call.headline(),
                    meeting: call.named.then(|| call.title.clone()),
                    app: label.to_owned(),
                    can_always_record: !call.is_unresolved_browser(),
                    seconds: OFFER_TIMEOUT_S as u32,
                }));
            }
            CallEvent::WithdrawOffer(id) => {
                self.close_card_if(
                    |c| matches!(c, CallCard::Offer { id: open, .. } if *open == id),
                );
            }
            CallEvent::Record(call) => self.start_call_meeting(call, true),
            CallEvent::Seen { key, label } => self.remember_call_app(key, label),
            CallEvent::Ending { app, seconds } => {
                self.show_call_card(Some(CallCard::Ending { app, seconds }));
            }
            CallEvent::EndingCanceled => {
                self.close_card_if(|c| matches!(c, CallCard::Ending { .. }));
            }
            CallEvent::Stop => self.stop_active_meeting(),
        }
    }

    fn check_in(&self, now: f64, in_meeting: bool, every_minutes: u32) {
        let mut state = self.calls.lock();
        let step = (now - state.last_step_s).clamp(0.0, 5.0);
        state.last_step_s = now;
        if !in_meeting {
            state.recorded_s = 0.0;
            state.checked_in_at_s = 0.0;
            return;
        }
        if self.meetings.engine.lifecycle_state() != MeetingState::Paused {
            state.recorded_s += step;
        }
        let every = f64::from(every_minutes) * 60.0;
        if every > 0.0 && state.recorded_s - state.checked_in_at_s >= every && state.card.is_none()
        {
            state.checked_in_at_s = state.recorded_s;
            let minutes = (state.recorded_s / 60.0).round() as u32;
            drop(state);
            self.show_call_card(Some(CallCard::CheckIn { minutes }));
        }
    }

    /// The card to show now, for a window that has just opened.
    #[must_use]
    pub fn call_card(&self) -> Option<CallCard> {
        self.calls.lock().card.clone()
    }

    fn show_call_card(&self, card: Option<CallCard>) {
        self.calls.lock().card.clone_from(&card);
        self.event_emitter
            .emit("call:card", json!({ "card": card }));
    }

    fn close_card_if(&self, is_that: impl Fn(&CallCard) -> bool) {
        let open = self.calls.lock().card.as_ref().is_some_and(is_that);
        if open {
            self.show_call_card(None);
        }
    }

    /// A button on the call card, or `timeout` when it closed by itself.
    pub fn answer_call_card(self: &Arc<Self>, action: &str) -> ControllerResult<()> {
        let Some(card) = self.call_card() else {
            return Ok(());
        };
        self.show_call_card(None);
        match (card, action) {
            (CallCard::Offer { id, .. }, "timeout") => {
                self.calls.lock().watcher.offer_timed_out(id);
            }
            (CallCard::Offer { id, .. }, _) => {
                let Some(call) = self.calls.lock().watcher.answer_offer(id) else {
                    return Ok(());
                };
                match action {
                    "start" => self.start_call_meeting(call, false),
                    "always_record" => {
                        self.set_call_rule(&call, "always_record")?;
                        self.start_call_meeting(call, true);
                    }
                    "dont_offer" => self.set_call_rule(&call, "dont_offer")?,
                    _ => {}
                }
            }
            (_, "stop") => self.stop_active_meeting(),
            (CallCard::Ending { .. }, "keep") => {
                self.calls.lock().watcher.keep_recording();
            }
            // Closing the countdown does not cancel it.
            (card @ CallCard::Ending { .. }, _) => self.show_call_card(Some(card)),
            _ => {}
        }
        Ok(())
    }

    fn start_call_meeting(self: &Arc<Self>, call: CallCandidate, automatic: bool) {
        let ctrl = Arc::clone(self);
        spawn_async(async move {
            let title = call.meeting_title();
            let app = call.app_label().to_owned();
            ctrl.calls.lock().starting = Some((call, automatic));
            let started = ctrl.start_desktop_meeting(title, false).await;
            ctrl.calls.lock().starting = None;
            match started {
                Ok(_) if automatic => ctrl.show_call_card(Some(CallCard::Started { app })),
                Ok(_) => {}
                Err(err) => ctrl.emit_ui_event(
                    "toast",
                    json!({
                        "message": format!("Could not record the {app} call: {err}"),
                        "tone": "warning",
                    }),
                ),
            }
        });
    }

    fn stop_active_meeting(self: &Arc<Self>) {
        let Some(id) = self.meetings.engine.active_meeting_id() else {
            return;
        };
        self.close_card_if(|c| !matches!(c, CallCard::Offer { .. }));
        let ctrl = Arc::clone(self);
        spawn_async(async move {
            if let Err(err) = ctrl.stop_meeting(&id).await {
                warn!("Could not stop the meeting: {err}");
            }
        });
    }

    /// Link a meeting that has just started to its call.
    pub(crate) fn call_meeting_started(&self) {
        let rules = rules(&self.core_settings_snapshot());
        let audio = self.calls.audio();
        let mut state = self.calls.lock();
        let call = state.starting.take();
        let event = state.watcher.meeting_started(
            call.as_ref().map(|(c, _)| c),
            call.as_ref().is_some_and(|(_, automatic)| *automatic),
            &rules,
            audio.as_ref(),
        );
        drop(state);
        if event.is_some() {
            self.close_card_if(|c| matches!(c, CallCard::Offer { .. }));
        }
    }

    pub(crate) fn call_meeting_stopped(&self) {
        let now = self.calls.now();
        self.calls.lock().watcher.meeting_stopped(now);
        self.close_card_if(|c| !matches!(c, CallCard::Offer { .. }));
    }

    fn set_call_rule(&self, call: &CallCandidate, policy: &str) -> ControllerResult<()> {
        let (key, label) = call.provider();
        self.save_call_app(key, label, policy, true)
    }

    fn remember_call_app(&self, key: &str, label: &str) {
        if let Err(err) = self.save_call_app(key, label, "default", false) {
            warn!("Could not save the call app list: {err}");
        }
    }

    fn save_call_app(
        &self,
        key: &str,
        label: &str,
        policy: &str,
        replace: bool,
    ) -> ControllerResult<()> {
        let known = self
            .core_settings_snapshot()
            .meetings
            .meeting_call_detection_apps
            .contains_key(key);
        if known && !replace {
            return Ok(());
        }
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            next.meetings
                .meeting_call_detection_apps
                .insert(key.to_owned(), json!({ "label": label, "policy": policy }));
            Ok(next)
        })
    }

    /// Common call apps and every one seen so far, with their rules.
    #[must_use]
    pub fn list_call_apps(&self) -> Vec<CallAppRule> {
        let saved = self
            .core_settings_snapshot()
            .meetings
            .meeting_call_detection_apps;
        let policy = |key: &str| {
            saved
                .get(key)
                .and_then(|v| v["policy"].as_str())
                .unwrap_or("default")
                .to_owned()
        };
        let mut out: Vec<CallAppRule> = CONFIGURABLE_PROVIDERS
            .iter()
            .map(|(key, label)| CallAppRule {
                key: (*key).to_owned(),
                label: (*label).to_owned(),
                policy: policy(key),
            })
            .collect();
        for (key, value) in &saved {
            if !out.iter().any(|r| r.key == *key) {
                out.push(CallAppRule {
                    key: key.clone(),
                    label: value["label"].as_str().unwrap_or(key).to_owned(),
                    policy: policy(key),
                });
            }
        }
        out
    }

    pub fn set_call_app_rule(&self, key: &str, policy: &str) -> ControllerResult<Vec<CallAppRule>> {
        if !matches!(policy, "default" | "ask" | "always_record" | "dont_offer") {
            return Err(ControllerError::InvalidInput(format!(
                "Unknown call rule: {policy}"
            )));
        }
        let label = self
            .list_call_apps()
            .into_iter()
            .find(|r| r.key == key)
            .ok_or_else(|| ControllerError::NotFound("That call app is not listed.".to_owned()))?
            .label;
        self.save_call_app(key, &label, policy, true)?;
        Ok(self.list_call_apps())
    }
}
