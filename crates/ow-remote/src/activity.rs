//! In-memory per-device activity counters and recent event log for the Remote Engine host
//! dashboard (`A17-31`, `services/remote_asr/activity.py`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

/// Default maximum number of recent events retained by [`HostActivity`].
pub const DEFAULT_MAX_EVENTS: usize = 60;

/// Maximum Unicode scalar values retained in a single-line failure reason (including `"…"`).
pub const MAX_FAILURE_REASON_CHARS: usize = 160;

/// Injectable wall clock returning Unix seconds as `f64` (matches Python `time.time()`).
pub trait ActivityClock: Send + Sync {
    fn now_secs(&self) -> f64;
}

/// System wall clock backed by [`SystemTime::now`].
#[derive(Debug, Default)]
pub struct SystemActivityClock;

impl ActivityClock for SystemActivityClock {
    fn now_secs(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    }
}

/// Deterministic manual wall clock for golden-vector and unit tests.
#[derive(Debug)]
pub struct FakeActivityClock {
    now: Mutex<f64>,
}

impl FakeActivityClock {
    #[must_use]
    pub fn new(initial_secs: f64) -> Self {
        Self {
            now: Mutex::new(initial_secs),
        }
    }

    pub fn tick(&self, delta_secs: f64) {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard += delta_secs;
    }

    pub fn set(&self, secs: f64) {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = secs;
    }
}

impl ActivityClock for FakeActivityClock {
    fn now_secs(&self) -> f64 {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Returns an empty host activity snapshot matching `services/remote_asr/activity.py:empty_snapshot`.
#[must_use]
pub fn empty_snapshot(since: f64) -> Value {
    json!({
        "since": since,
        "serial": 0,
        "totals": {
            "transcriptions": 0,
            "audio_s": 0.0,
            "host_s": 0.0,
            "previews": 0,
            "errors": 0,
        },
        "devices": {},
        "events": [],
    })
}

/// Rounds `val` to `decimals` decimal places using round-half-to-even (matching Python `round()`).
fn round_half_even(val: f64, decimals: u32) -> f64 {
    let factor = 10_f64.powi(decimals as i32);
    let rounded = (val * factor).round_ties_even() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Collapses all whitespace runs into a single ASCII space and truncates to
/// [`MAX_FAILURE_REASON_CHARS`] characters with a trailing `"…"` when over the limit.
fn sanitize_failure_reason(reason: &str) -> String {
    let collapsed: String = reason
        .split(|c: char| c.is_whitespace() || matches!(c, '\x1c'..='\x1f'))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let count = collapsed.chars().count();
    if count <= MAX_FAILURE_REASON_CHARS {
        return collapsed;
    }
    let truncated: String = collapsed
        .chars()
        .take(MAX_FAILURE_REASON_CHARS - 1)
        .collect();
    format!("{truncated}\u{2026}")
}

#[derive(Debug, Clone)]
struct DeviceCounters {
    name: String,
    transcriptions: u64,
    audio_s: f64,
    host_s: f64,
    previews: u64,
    errors: u64,
    last_at: f64,
}

#[derive(Debug)]
struct ActivityInner {
    since: f64,
    serial: u64,
    max_events: usize,
    connections: HashMap<String, usize>,
    devices: HashMap<String, DeviceCounters>,
    events: VecDeque<Value>,
}

/// Thread-safe host activity tracker matching `services/remote_asr/activity.py:HostActivity`.
pub struct HostActivity {
    clock: Arc<dyn ActivityClock>,
    inner: Mutex<ActivityInner>,
}

impl HostActivity {
    /// Creates a new activity tracker with the system clock and default 60-event ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::with_clock(Arc::new(SystemActivityClock), DEFAULT_MAX_EVENTS)
    }

    /// Creates a new activity tracker with an injectable clock and event capacity.
    #[must_use]
    pub fn with_clock(clock: Arc<dyn ActivityClock>, max_events: usize) -> Self {
        let since = clock.now_secs();
        Self {
            clock,
            inner: Mutex::new(ActivityInner {
                since,
                serial: 0,
                max_events,
                connections: HashMap::new(),
                devices: HashMap::new(),
                events: VecDeque::with_capacity(max_events.min(256)),
            }),
        }
    }

    /// Starts a new sharing session: clears counters, connections, and events, updates `since`,
    /// and keeps `serial` monotonically rising (`A17-31`).
    pub fn reset(&self) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.since = now;
        guard.connections.clear();
        guard.devices.clear();
        guard.events.clear();
        guard.serial += 1;
    }

    /// Records a client connection. Only emits a `"connected"` event on the first live connection
    /// for `device_id`.
    pub fn connected(&self, device_id: &str, name: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = guard.connections.entry(device_id.to_owned()).or_insert(0);
        *count += 1;
        let is_first = *count == 1;
        Self::touch_device_locked(&mut guard, device_id, name, now);
        if is_first {
            let display = Self::device_name_locked(&guard, device_id, name);
            Self::push_event_locked(
                &mut guard,
                json!({
                    "at": now,
                    "kind": "connected",
                    "device_id": device_id,
                    "name": display,
                }),
            );
        }
    }

    /// Records a client disconnection. Only emits a `"disconnected"` event when the last live
    /// connection for `device_id` closes.
    pub fn disconnected(&self, device_id: &str, name: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(count) = guard.connections.get_mut(device_id) else {
            return;
        };
        if *count > 1 {
            *count -= 1;
            return;
        }
        guard.connections.remove(device_id);
        let display = Self::device_name_locked(&guard, device_id, name);
        Self::push_event_locked(
            &mut guard,
            json!({
                "at": now,
                "kind": "disconnected",
                "device_id": device_id,
                "name": display,
            }),
        );
    }

    /// Records a completed transcription for `device_id`.
    pub fn transcribed(&self, device_id: &str, name: &str, audio_s: f64, host_s: f64) {
        let now = self.clock.now_secs();
        let audio = audio_s.max(0.0);
        let host = host_s.max(0.0);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = Self::touch_device_locked(&mut guard, device_id, name, now);
        entry.transcriptions += 1;
        entry.audio_s += audio;
        entry.host_s += host;
        let display = entry.name.clone();
        Self::push_event_locked(
            &mut guard,
            json!({
                "at": now,
                "kind": "transcribed",
                "device_id": device_id,
                "name": display,
                "audio_s": round_half_even(audio, 2),
                "host_s": round_half_even(host, 3),
            }),
        );
    }

    /// Records a live preview decode for `device_id` (increments counter; does not flood the event
    /// log).
    pub fn previewed(&self, device_id: &str, name: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = Self::touch_device_locked(&mut guard, device_id, name, now);
        entry.previews += 1;
        guard.serial += 1;
    }

    /// Records a failed request for `device_id` with a single-line reason capped at 160 chars.
    pub fn failed(&self, device_id: &str, name: &str, reason: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = Self::touch_device_locked(&mut guard, device_id, name, now);
        entry.errors += 1;
        let display = entry.name.clone();
        Self::push_event_locked(
            &mut guard,
            json!({
                "at": now,
                "kind": "failed",
                "device_id": device_id,
                "name": display,
                "reason": sanitize_failure_reason(reason),
            }),
        );
    }

    /// Records a newly paired computer.
    pub fn paired(&self, device_id: &str, name: &str, via: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = Self::touch_device_locked(&mut guard, device_id, name, now);
        let display = entry.name.clone();
        Self::push_event_locked(
            &mut guard,
            json!({
                "at": now,
                "kind": "paired",
                "device_id": device_id,
                "name": display,
                "via": via,
            }),
        );
    }

    /// Records a model switch initiated by a paired computer.
    pub fn switched(&self, name: &str, label: &str) {
        let now = self.clock.now_secs();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::push_event_locked(
            &mut guard,
            json!({
                "at": now,
                "kind": "switched",
                "name": name,
                "label": label,
            }),
        );
    }

    /// Updates a tracked device's display name across its counters and existing events.
    pub fn renamed(&self, device_id: &str, new_name: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = false;
        if let Some(entry) = guard.devices.get_mut(device_id) {
            entry.name = new_name.to_owned();
            changed = true;
        }
        for ev in &mut guard.events {
            if ev.get("device_id").and_then(Value::as_str) == Some(device_id)
                && let Some(obj) = ev.as_object_mut()
            {
                obj.insert("name".to_owned(), Value::String(new_name.to_owned()));
                changed = true;
            }
        }
        if changed {
            guard.serial += 1;
        }
    }

    /// Returns a JSON snapshot with totals, per-device counters, and newest-first events (capped to
    /// `events_limit` when `Some(n)`).
    #[must_use]
    pub fn snapshot(&self, events_limit: Option<isize>) -> Value {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut total_transcriptions = 0u64;
        let mut total_audio_s = 0.0_f64;
        let mut total_host_s = 0.0_f64;
        let mut total_previews = 0u64;
        let mut total_errors = 0u64;

        let mut devices_map = Map::new();
        for (id, counters) in &guard.devices {
            total_transcriptions += counters.transcriptions;
            total_audio_s += counters.audio_s;
            total_host_s += counters.host_s;
            total_previews += counters.previews;
            total_errors += counters.errors;
            devices_map.insert(
                id.clone(),
                json!({
                    "name": counters.name,
                    "transcriptions": counters.transcriptions,
                    "audio_s": round_half_even(counters.audio_s, 2),
                    "host_s": round_half_even(counters.host_s, 3),
                    "previews": counters.previews,
                    "errors": counters.errors,
                    "last_at": counters.last_at,
                }),
            );
        }

        let events_vec: Vec<Value> = match events_limit {
            None => guard.events.iter().rev().cloned().collect(),
            Some(limit) if limit <= 0 => Vec::new(),
            Some(limit) => guard
                .events
                .iter()
                .rev()
                .take(limit as usize)
                .cloned()
                .collect(),
        };

        json!({
            "since": guard.since,
            "serial": guard.serial,
            "totals": {
                "transcriptions": total_transcriptions,
                "audio_s": round_half_even(total_audio_s, 2),
                "host_s": round_half_even(total_host_s, 3),
                "previews": total_previews,
                "errors": total_errors,
            },
            "devices": devices_map,
            "events": events_vec,
        })
    }

    fn touch_device_locked<'a>(
        guard: &'a mut ActivityInner,
        device_id: &str,
        name: &str,
        now: f64,
    ) -> &'a mut DeviceCounters {
        let entry = guard
            .devices
            .entry(device_id.to_owned())
            .or_insert_with(|| DeviceCounters {
                name: name.to_owned(),
                transcriptions: 0,
                audio_s: 0.0,
                host_s: 0.0,
                previews: 0,
                errors: 0,
                last_at: now,
            });
        if !name.is_empty() {
            entry.name = name.to_owned();
        }
        entry.last_at = now;
        entry
    }

    fn device_name_locked(guard: &ActivityInner, device_id: &str, fallback: &str) -> String {
        if !fallback.is_empty() {
            fallback.to_owned()
        } else {
            guard
                .devices
                .get(device_id)
                .map(|c| c.name.clone())
                .unwrap_or_default()
        }
    }

    fn push_event_locked(guard: &mut ActivityInner, event: Value) {
        if guard.max_events > 0 {
            if guard.events.len() >= guard.max_events {
                guard.events.pop_front();
            }
            guard.events.push_back(event);
        }
        guard.serial += 1;
    }
}

impl Default for HostActivity {
    fn default() -> Self {
        Self::new()
    }
}
