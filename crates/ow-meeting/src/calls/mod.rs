//! Call detection: offers Meeting Mode when a call starts and stops it when the call ends.
//!
//! [`CallWatcher`] is a state machine driven by [`CallWatcher::step`] with an explicit time in
//! seconds, so tests need neither threads nor sleeping. Only which apps use audio is read, never
//! the audio itself.

pub mod catalog;

use std::collections::HashSet;

pub use catalog::{
    AudioApp, CONFIGURABLE_PROVIDERS, CallCandidate, CallPolicy, CallRules, looks_like_call_title,
};
use catalog::{candidate, is_browser, only_call_app, primary_app};

/// A dismissed or recorded call is not offered again until it has been gone this long.
const FORGET_AFTER_S: f64 = 60.0;
/// A call app must be silent this long before its call counts as ended.
const CALL_ENDED_AFTER_S: f64 = 3.0;
/// Countdown before the meeting stops.
pub const AUTO_STOP_GRACE_S: f64 = 30.0;
/// A longer gap between steps means the computer slept, so waiting starts again.
const MAX_STEP_GAP_S: f64 = 10.0;
/// Short microphone dropouts that do not restart the wait.
const DROPOUT_S: f64 = 2.0;
/// How long an offer stays on screen.
pub const OFFER_TIMEOUT_S: f64 = 20.0;

/// Reads which apps use audio now.
pub trait AudioActivity: Send + Sync {
    /// Apps with an open microphone stream, this app excluded.
    fn microphone_apps(&self) -> Result<Vec<AudioApp>, String>;
    /// Apps playing sound, this app excluded.
    fn playing_apps(&self) -> Result<Vec<AudioApp>, String>;
    /// Titles of the visible windows of a browser, by canonical ID.
    fn window_titles(&self, canonical_id: &str) -> Vec<String>;
}

/// What the app should do after a step.
#[derive(Debug, Clone, PartialEq)]
pub enum CallEvent {
    Offer {
        id: u64,
        call: CallCandidate,
    },
    WithdrawOffer(u64),
    Record(CallCandidate),
    /// A call app or site seen for the first time, for the Settings list.
    Seen {
        key: &'static str,
        label: &'static str,
    },
    Ending {
        app: String,
        seconds: u32,
    },
    EndingCanceled,
    Stop,
}

struct Pending {
    key: String,
    application: &'static str,
    unresolved: bool,
    since: f64,
    last: f64,
}

/// Why a call is not offered again while it goes on.
#[derive(Clone, Copy, PartialEq)]
enum Reason {
    Offered(u64),
    Answered,
    Recorded,
    TimedOut,
}

struct Snoozed {
    call: CallCandidate,
    reason: Reason,
    last_present: f64,
}

impl Snoozed {
    fn covers(&self, other: &CallCandidate) -> bool {
        if self.call.key == other.key {
            return true;
        }
        // Another Meet room in the same browser is another call.
        let other_room = matches!(
            (&self.call.call_code, &other.call_code),
            (Some(a), Some(b)) if a != b
        );
        self.call.application == other.application && !other_room
    }

    fn forget_after(&self) -> f64 {
        match self.reason {
            Reason::Offered(_) | Reason::Answered => FORGET_AFTER_S,
            Reason::Recorded => CALL_ENDED_AFTER_S,
            Reason::TimedOut => 0.0,
        }
    }
}

/// Follows the call of a running meeting.
struct EndTracker {
    app: String,
    label: String,
    seen_on_microphone: bool,
    absent_since: Option<f64>,
    deadline: Option<f64>,
    kept: bool,
}

#[derive(Default)]
pub struct CallWatcher {
    pending: Option<Pending>,
    snoozed: Option<Snoozed>,
    end: Option<EndTracker>,
    seen: HashSet<&'static str>,
    next_offer: u64,
}

impl CallWatcher {
    /// Look at the audio apps once. `in_meeting` chooses between finding a call and watching for
    /// the end of the current one.
    pub fn step(
        &mut self,
        now: f64,
        rules: &CallRules,
        in_meeting: bool,
        audio: &dyn AudioActivity,
    ) -> Vec<CallEvent> {
        if in_meeting {
            return self.watch_end(now, rules, audio);
        }
        if !rules.is_watching() {
            self.pending = None;
            return self.withdraw().into_iter().collect();
        }
        let Ok(apps) = audio.microphone_apps() else {
            return Vec::new();
        };
        let call = primary_app(&apps).and_then(|app| {
            let titles = app
                .canonical()
                .filter(|id| is_browser(id))
                .map(|id| audio.window_titles(id))
                .unwrap_or_default();
            let title = titles
                .iter()
                .find(|t| looks_like_call_title(t))
                .or(titles.first());
            candidate(app, title.map(String::as_str))
        });
        let mut events = Vec::new();
        if let Some((key, label)) = call.as_ref().map(CallCandidate::provider)
            && self.seen.insert(key)
        {
            events.push(CallEvent::Seen { key, label });
        }
        events.extend(self.observe(call, rules, now));
        events
    }

    fn observe(
        &mut self,
        call: Option<CallCandidate>,
        rules: &CallRules,
        now: f64,
    ) -> Vec<CallEvent> {
        let mut events = Vec::new();
        if let Some(snoozed) = &mut self.snoozed {
            if call.as_ref().is_some_and(|c| snoozed.covers(c)) {
                snoozed.last_present = now;
                self.pending = None;
                return events;
            }
            if now - snoozed.last_present >= snoozed.forget_after() {
                events.extend(self.withdraw());
                self.snoozed = None;
            }
        }
        let Some(call) = call else {
            if self
                .pending
                .as_ref()
                .is_some_and(|p| now - p.last > DROPOUT_S)
            {
                self.pending = None;
            }
            return events;
        };
        let policy = call.policy(rules);
        if policy == CallPolicy::DontOffer {
            self.pending = None;
            return events;
        }
        // A browser whose title now names the site keeps the time it has already waited.
        let pending = self
            .pending
            .take()
            .filter(|p| p.key == call.key || (p.unresolved && p.application == call.application));
        let since = match pending {
            Some(p) if now - p.last <= MAX_STEP_GAP_S => p.since,
            _ => now,
        };
        if now - since < call.required_hold_s() {
            self.pending = Some(Pending {
                unresolved: call.is_unresolved_browser(),
                key: call.key,
                application: call.application,
                since,
                last: now,
            });
            return events;
        }
        // An unnamed site is never recorded without asking: that would be every microphone use.
        let record = policy == CallPolicy::AlwaysRecord && !call.is_unresolved_browser();
        events.extend(self.withdraw());
        let reason = if record {
            events.push(CallEvent::Record(call.clone()));
            Reason::Answered
        } else {
            self.next_offer += 1;
            events.push(CallEvent::Offer {
                id: self.next_offer,
                call: call.clone(),
            });
            Reason::Offered(self.next_offer)
        };
        self.snoozed = Some(Snoozed {
            call,
            reason,
            last_present: now,
        });
        events
    }

    fn withdraw(&mut self) -> Option<CallEvent> {
        let snoozed = self.snoozed.as_mut()?;
        let Reason::Offered(id) = snoozed.reason else {
            return None;
        };
        snoozed.reason = Reason::Answered;
        Some(CallEvent::WithdrawOffer(id))
    }

    fn close_offer(&mut self, id: u64, reason: Reason) -> Option<CallCandidate> {
        let snoozed = self.snoozed.as_mut()?;
        if snoozed.reason != Reason::Offered(id) {
            return None;
        }
        snoozed.reason = reason;
        Some(snoozed.call.clone())
    }

    /// The user answered an offer. Returns its call unless the offer is no longer open.
    pub fn answer_offer(&mut self, id: u64) -> Option<CallCandidate> {
        self.close_offer(id, Reason::Answered)
    }

    /// Nobody answered in time.
    pub fn offer_timed_out(&mut self, id: u64) {
        self.close_offer(id, Reason::TimedOut);
    }

    /// A meeting began, from `call` or by hand. By hand, it is linked to a single native call app.
    pub fn meeting_started(
        &mut self,
        call: Option<&CallCandidate>,
        automatic: bool,
        rules: &CallRules,
        audio: &dyn AudioActivity,
    ) -> Option<CallEvent> {
        let app = match call {
            Some(call) => Some((call.application, call.app_label())),
            None if rules.auto_stop => audio
                .microphone_apps()
                .ok()
                .and_then(|apps| only_call_app(&apps)),
            None => None,
        };
        self.end = app.map(|(app, label)| EndTracker {
            app: app.to_owned(),
            label: label.to_owned(),
            seen_on_microphone: automatic,
            absent_since: None,
            deadline: None,
            kept: false,
        });
        self.pending = None;
        self.withdraw()
    }

    /// The meeting stopped. The call it recorded can be offered again soon after it ends.
    pub fn meeting_stopped(&mut self, now: f64) -> Option<CallEvent> {
        if let Some(snoozed) = &mut self.snoozed {
            if now - snoozed.last_present >= CALL_ENDED_AFTER_S {
                self.snoozed = None;
            } else {
                snoozed.reason = Reason::Recorded;
            }
        }
        self.end
            .take()
            .and_then(|t| t.deadline)
            .map(|_| CallEvent::EndingCanceled)
    }

    /// Keep recording although the call ended.
    pub fn keep_recording(&mut self) -> Option<CallEvent> {
        let end = self.end.as_mut()?;
        end.kept = true;
        end.absent_since = None;
        end.deadline.take().map(|_| CallEvent::EndingCanceled)
    }

    fn watch_end(
        &mut self,
        now: f64,
        rules: &CallRules,
        audio: &dyn AudioActivity,
    ) -> Vec<CallEvent> {
        let Some(end) = &mut self.end else {
            return Vec::new();
        };
        let uses = |apps: Result<Vec<AudioApp>, String>| {
            apps.map(|apps| apps.iter().any(|a| a.canonical() == Some(end.app.as_str())))
        };
        let on_microphone = uses(audio.microphone_apps());
        // Someone muted in a call still hears it, and a failed read must never stop a meeting.
        let present = match &on_microphone {
            Ok(false) if rules.auto_stop => uses(audio.playing_apps()).unwrap_or(true),
            Ok(on) => *on,
            Err(_) => true,
        };
        end.seen_on_microphone |= on_microphone == Ok(true);
        if present && let Some(snoozed) = &mut self.snoozed {
            snoozed.last_present = now;
        }
        if !rules.auto_stop || present {
            end.absent_since = None;
            return end
                .deadline
                .take()
                .map(|_| CallEvent::EndingCanceled)
                .into_iter()
                .collect();
        }
        if end.kept || !end.seen_on_microphone {
            return Vec::new();
        }
        if let Some(deadline) = end.deadline {
            if now < deadline {
                return Vec::new();
            }
            // One stop per meeting, even while it is still saving.
            self.end = None;
            return vec![CallEvent::Stop];
        }
        let since = *end.absent_since.get_or_insert(now);
        if now - since < CALL_ENDED_AFTER_S {
            return Vec::new();
        }
        end.deadline = Some(now + AUTO_STOP_GRACE_S);
        vec![CallEvent::Ending {
            app: end.label.clone(),
            seconds: AUTO_STOP_GRACE_S as u32,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        microphone: Mutex<Vec<&'static str>>,
        playing: Mutex<Vec<&'static str>>,
        title: Mutex<Option<&'static str>>,
        broken: Mutex<bool>,
    }

    impl Fake {
        fn set(&self, microphone: &[&'static str]) {
            *self.microphone.lock().unwrap() = microphone.to_vec();
        }

        fn apps(&self, list: &Mutex<Vec<&'static str>>) -> Result<Vec<AudioApp>, String> {
            if *self.broken.lock().unwrap() {
                return Err("no audio service".into());
            }
            Ok(list
                .lock()
                .unwrap()
                .iter()
                .map(|id| AudioApp {
                    id: (*id).to_owned(),
                    name: String::new(),
                })
                .collect())
        }
    }

    impl AudioActivity for Fake {
        fn microphone_apps(&self) -> Result<Vec<AudioApp>, String> {
            self.apps(&self.microphone)
        }
        fn playing_apps(&self) -> Result<Vec<AudioApp>, String> {
            self.apps(&self.playing)
        }
        fn window_titles(&self, _: &str) -> Vec<String> {
            self.title
                .lock()
                .unwrap()
                .iter()
                .map(ToString::to_string)
                .collect()
        }
    }

    struct Rig {
        watcher: CallWatcher,
        audio: Fake,
        rules: CallRules,
        now: f64,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                watcher: CallWatcher::default(),
                audio: Fake::default(),
                rules: CallRules {
                    auto_stop: true,
                    ..Default::default()
                },
                now: 100.0,
            }
        }

        /// Step once a second and return the events, without the first sighting of an app.
        fn run(&mut self, seconds: u32, in_meeting: bool) -> Vec<CallEvent> {
            let mut out = Vec::new();
            for _ in 0..seconds {
                self.now += 1.0;
                out.extend(
                    self.watcher
                        .step(self.now, &self.rules, in_meeting, &self.audio)
                        .into_iter()
                        .filter(|e| !matches!(e, CallEvent::Seen { .. })),
                );
            }
            out
        }

        fn offer(&mut self, seconds: u32) -> (u64, CallCandidate) {
            match self.run(seconds, false).as_slice() {
                [CallEvent::Offer { id, call }] => (*id, call.clone()),
                other => panic!("expected one offer, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_call_is_offered_once_and_again_only_after_it_has_been_gone() {
        let mut rig = Rig::new();
        rig.audio.set(&["Zoom.exe", "chrome.exe"]);
        let (id, call) = rig.offer(4);
        assert_eq!(call.headline(), "Zoom call detected");
        assert_eq!(call.meeting_title(), "Zoom call");
        assert!(rig.watcher.answer_offer(id).is_some());
        assert!(rig.watcher.answer_offer(id).is_none(), "answered twice");
        assert!(rig.run(30, false).is_empty());
        rig.audio.set(&[]);
        rig.run(30, false);
        rig.audio.set(&["Zoom.exe"]);
        assert!(rig.run(10, false).is_empty(), "back within a minute");
        rig.audio.set(&[]);
        rig.run(61, false);
        rig.audio.set(&["Zoom.exe"]);
        rig.offer(4);
    }

    #[test]
    fn voice_notes_and_other_apps_are_not_offered() {
        let mut rig = Rig::new();
        rig.audio.set(&["obs64.exe"]);
        assert!(rig.run(30, false).is_empty());
        rig.audio.set(&["WhatsApp.exe"]);
        assert!(rig.run(15, false).is_empty());
        rig.audio.set(&[]);
        assert!(rig.run(5, false).is_empty());
    }

    #[test]
    fn a_browser_is_named_by_its_window_title_and_keeps_its_waiting_time() {
        let mut rig = Rig::new();
        rig.audio.set(&["msedge.exe"]);
        assert!(rig.run(10, false).is_empty());
        *rig.audio.title.lock().unwrap() = Some("Meet - Design sync - Microsoft Edge");
        let (_, call) = rig.offer(1);
        assert_eq!(call.meeting_title(), "Design sync");
        assert_eq!(call.provider(), ("meet.google.com", "Google Meet"));

        let title = |t: &str| {
            candidate(
                &AudioApp {
                    id: "chrome.exe".into(),
                    name: String::new(),
                },
                Some(t),
            )
            .unwrap()
        };
        assert_eq!(
            title("Meet – abc-defg-hij").call_code.as_deref(),
            Some("abc-defg-hij")
        );
        assert_eq!(
            title("Standup | Microsoft Teams").provider().0,
            "com.microsoft.teams2"
        );
        assert!(title("Cat pictures - Google Chrome").is_unresolved_browser());
    }

    #[test]
    fn rules_decide_per_app_and_never_record_an_unnamed_site() {
        let mut rig = Rig::new();
        let apps = BTreeMapExt::from([
            ("com.hnc.Discord", "dont_offer"),
            ("us.zoom.xos", "always_record"),
        ]);
        rig.rules = CallRules::from_settings("ask", &apps, true);
        rig.audio.set(&["Discord.exe"]);
        assert!(rig.run(10, false).is_empty());
        rig.audio.set(&["Zoom.exe"]);
        assert!(matches!(
            rig.run(4, false).as_slice(),
            [CallEvent::Record(_)]
        ));

        let mut rig = Rig::new();
        rig.rules = CallRules::from_settings("always_record", &BTreeMapExt::from([]), true);
        rig.audio.set(&["firefox.exe"]);
        rig.offer(22);
        rig.rules = CallRules::from_settings("dont_offer", &BTreeMapExt::from([]), true);
        assert!(matches!(
            rig.run(5, false).as_slice(),
            [CallEvent::WithdrawOffer(_)]
        ));
    }

    /// Settings-shaped rules: `{key: {"label": ..., "policy": ...}}`.
    struct BTreeMapExt;
    impl BTreeMapExt {
        fn from<const N: usize>(
            rules: [(&str, &str); N],
        ) -> std::collections::BTreeMap<String, serde_json::Value> {
            rules
                .into_iter()
                .map(|(k, p)| (k.to_owned(), serde_json::json!({"label": k, "policy": p})))
                .collect()
        }
    }

    #[test]
    fn the_meeting_stops_after_the_call_ends_but_not_while_muted_or_unreadable() {
        let mut rig = Rig::new();
        rig.audio.set(&["Zoom.exe"]);
        let (id, call) = rig.offer(4);
        rig.watcher.answer_offer(id);
        rig.watcher
            .meeting_started(Some(&call), false, &rig.rules, &rig.audio);
        assert!(rig.run(5, true).is_empty());
        // Muted: off the microphone but still playing the call.
        rig.audio.set(&[]);
        *rig.audio.playing.lock().unwrap() = vec!["Zoom.exe"];
        assert!(rig.run(60, true).is_empty());
        *rig.audio.broken.lock().unwrap() = true;
        assert!(rig.run(60, true).is_empty());
        *rig.audio.broken.lock().unwrap() = false;

        rig.audio.playing.lock().unwrap().clear();
        assert!(matches!(
            rig.run(5, true).as_slice(),
            [CallEvent::Ending { seconds: 30, .. }]
        ));
        rig.audio.set(&["Zoom.exe"]);
        assert_eq!(rig.run(1, true), [CallEvent::EndingCanceled]);
        rig.audio.set(&[]);
        let events = rig.run(40, true);
        assert_eq!(events.last(), Some(&CallEvent::Stop));
        rig.watcher.meeting_stopped(rig.now);
        rig.audio.set(&["Zoom.exe"]);
        rig.offer(4);
    }

    #[test]
    fn keep_recording_and_a_meeting_started_by_hand() {
        let mut rig = Rig::new();
        rig.audio.set(&["Teams.exe"]);
        rig.watcher
            .meeting_started(None, false, &rig.rules, &rig.audio);
        rig.run(2, true);
        rig.audio.set(&[]);
        assert_eq!(rig.run(6, true).len(), 1);
        assert_eq!(
            rig.watcher.keep_recording(),
            Some(CallEvent::EndingCanceled)
        );
        assert!(rig.run(60, true).is_empty());

        // Two call apps: no telling which one the meeting is for.
        rig.watcher.meeting_stopped(rig.now);
        rig.audio.set(&["Teams.exe", "Zoom.exe"]);
        rig.watcher
            .meeting_started(None, false, &rig.rules, &rig.audio);
        rig.audio.set(&[]);
        assert!(rig.run(60, true).is_empty());
    }
}
