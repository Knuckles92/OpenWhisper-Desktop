//! Process-wide typed `EventBus` with broadcast delivery, bounded replay ring buffer,
//! per-type gap tracking, and `forget_replayable_events(entry_id)` (`ARCHITECTURE.md` amendment 17).
//!
//! Events carry dictated text and are kept in memory only (never logged).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{SecondsFormat, Utc};
use ow_core::{AppEvent, EventsGapReason};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::{AutomationError, AutomationResult};

/// Wire schema version carried in every event envelope (`v: 1`).
pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// Default replay ring buffer size matching OpenWhisper's `DEFAULT_BUFFER_SIZE`.
pub const DEFAULT_BUFFER_SIZE: usize = 500;

/// Broadcast channel capacity for live async subscribers.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 1024;

/// Synthetic gap event type (never published through the bus replay buffer).
pub const EVENTS_GAP_TYPE: &str = "events.gap";

/// Canonical subscriber labels matching OpenWhisper's live API and hook engines.
pub const LABEL_SSE: &str = "sse";
pub const LABEL_CLAUDE_CHANNEL: &str = "claude-channel";
pub const LABEL_WEBHOOKS: &str = "webhooks";
pub const LABEL_PROGRAMS: &str = "programs";
pub const LABEL_MCP_EVENTS: &str = "mcp-events";
pub const LABEL_PLUGINS: &str = "plugins";

/// Every public automation event type and its one-line OpenWhisper description
/// (`services/automation/catalog.py`).
pub const PUBLIC_EVENT_CATALOG: &[(&str, &str)] = &[
    (
        "recording.started",
        "A recording started (dictation, Command Mode or an action).",
    ),
    (
        "recording.stopped",
        "A recording stopped and is being transcribed.",
    ),
    (
        "recording.canceled",
        "A recording or transcription was canceled.",
    ),
    (
        "transcription.preview",
        "Live preview text while recording, at most four a second.",
    ),
    (
        "transcription.completed",
        "Finished text of a dictation, command, action or file.",
    ),
    ("transcription.failed", "A transcription or rewrite failed."),
    (
        "history.saved",
        "A finished transcription was saved to history.",
    ),
    ("action.ran", "An action ran, with whether it worked."),
    (
        "channel.message",
        "Words sent to Claude Code sessions listening on the channel.",
    ),
    (
        "route.decided",
        "Route by voice chose an action, or fell back to pasting.",
    ),
    (
        "filter.failed",
        "A text filter timed out or answered badly; the text was kept.",
    ),
    ("meeting.started", "A meeting started."),
    ("meeting.paused", "A live meeting was paused."),
    ("meeting.resumed", "A paused meeting resumed."),
    ("meeting.ended", "A meeting ended."),
    (
        "meeting.finalized",
        "Post-meeting transcription, polish and insights finished.",
    ),
    (
        "meeting.segments",
        "New finished lines of a meeting transcript.",
    ),
    (
        "meeting.voice_command",
        "Someone gave the meeting note-taker a spoken command.",
    ),
    (
        "meeting.human_guidance",
        "A participant edited meeting intent, user notes, or dashboard cards.",
    ),
    (
        "meeting.note_adjustment_requested",
        "A participant requested a live meeting note adjustment.",
    ),
    (
        "meeting.redecoded",
        "Post-meeting offline transcription replaced the live meeting transcript.",
    ),
    (
        "meeting.finalization_ready",
        "A meeting finished capture/transcription and is ready for external MCP finalization.",
    ),
    (
        "meeting.custom_report_requested",
        "A participant requested a tailored custom meeting report.",
    ),
    ("walkthrough.started", "A walkthrough recording started."),
    (
        "walkthrough.shot_added",
        "A screenshot was added to the active walkthrough.",
    ),
    (
        "walkthrough.finished",
        "A walkthrough finished and its documents were saved.",
    ),
    (
        "walkthrough.writeup_completed",
        "A walkthrough's AI write-up finished or failed.",
    ),
];

/// Returns `true` if `event_type` is a known public automation event type (excluding `events.gap`).
#[must_use]
pub fn is_public_event_type(event_type: &str) -> bool {
    PUBLIC_EVENT_CATALOG
        .iter()
        .any(|(name, _)| *name == event_type)
}

/// Returns `true` if `event_type` is known in the OpenWhisper catalog (including `events.gap`).
#[must_use]
pub fn is_known_event_type(event_type: &str) -> bool {
    event_type == EVENTS_GAP_TYPE || is_public_event_type(event_type)
}

/// Filter `types` to known public event types, preserving order and dropping duplicates.
#[must_use]
pub fn filter_public_event_types<'a>(types: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in types {
        if is_public_event_type(item) && seen.insert(item) {
            out.push(item.to_owned());
        }
    }
    out
}

/// Format current UTC time as OpenWhisper's millisecond ISO-8601 (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
#[must_use]
pub fn now_iso_ms() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Generate a fresh `evt_<24 hex>` event identifier.
#[must_use]
pub fn new_event_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("evt_{}", &hex[..24])
}

/// Wire-format event published through [`EventBus`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusEvent {
    pub id: String,
    pub seq: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub time: String,
    pub v: u32,
    pub data: Value,
    /// Optional strongly typed core event (not serialized to the wire).
    #[serde(skip)]
    pub app_event: Option<AppEvent>,
    /// Associated history/meeting/job identifiers for targeted replay forgetting.
    #[serde(skip)]
    pub entry_ids: Vec<String>,
}

impl BusEvent {
    /// Serialize the event to compact wire JSON (`{"id":...,"seq":...,"type":...,"time":...,"v":1,"data":...}`).
    pub fn to_wire_json(&self) -> AutomationResult<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// Serialize the event to wire JSON value.
    #[must_use]
    pub fn to_wire_value(&self) -> Value {
        json!({
            "id": self.id,
            "seq": self.seq,
            "type": self.event_type,
            "time": self.time,
            "v": self.v,
            "data": self.data,
        })
    }

    /// Build a synthetic `events.gap` event (`seq: 0`, never stored in replay buffer).
    #[must_use]
    pub fn gap(missed_from_seq: u64, reason: EventsGapReason) -> Self {
        let reason_str = match reason {
            EventsGapReason::Evicted => "evicted",
            EventsGapReason::Restarted => "restarted",
            EventsGapReason::Slow => "slow",
        };
        Self {
            id: new_event_id(),
            seq: 0,
            event_type: EVENTS_GAP_TYPE.to_owned(),
            time: now_iso_ms(),
            v: EVENT_SCHEMA_VERSION,
            data: json!({
                "missed_from_seq": missed_from_seq,
                "reason": reason_str,
            }),
            app_event: Some(AppEvent::EventsGap {
                missed_from_seq,
                reason,
            }),
            entry_ids: Vec::new(),
        }
    }

    /// Returns `true` if this event is associated with `entry_id` (record_id, meeting_id, or job_id).
    #[must_use]
    pub fn matches_entry_id(&self, entry_id: &str) -> bool {
        if entry_id.is_empty() {
            return false;
        }
        if self.entry_ids.iter().any(|id| id == entry_id) {
            return true;
        }
        if let Some(obj) = self.data.as_object() {
            for key in ["record_id", "meeting_id", "job_id", "entry_id"] {
                if obj.get(key).and_then(Value::as_str) == Some(entry_id) {
                    return true;
                }
            }
        }
        false
    }
}

struct BusInner {
    buffer: VecDeque<BusEvent>,
    buffer_capacity: usize,
    seq_base: u64,
    last_seq: u64,
    /// Per event type, the newest `seq` that was evicted or forgotten from `buffer`.
    dropped: HashMap<String, u64>,
    /// Active subscriber count per label (empty string for unlabeled).
    labels: HashMap<String, usize>,
    /// Total active subscribers.
    total_subscribers: usize,
    /// Map of `job_id -> record_id` seen in `history.saved` so forgetting by `record_id`
    /// also forgets the corresponding `transcription.completed` / `recording.*` events!
    record_to_jobs: HashMap<String, Vec<String>>,
}

/// Thread-safe, async-friendly process-wide event bus with bounded replay buffer.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<Mutex<BusInner>>,
    tx: broadcast::Sender<BusEvent>,
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.lock().ok();
        f.debug_struct("EventBus")
            .field("last_seq", &state.as_ref().map(|s| s.last_seq))
            .field("buffered", &state.as_ref().map(|s| s.buffer.len()))
            .field("subscribers", &state.as_ref().map(|s| s.total_subscribers))
            .finish()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_BUFFER_SIZE, 0)
    }
}

impl EventBus {
    /// Create a new `EventBus` with explicit replay `buffer_size` and starting `seq_base`.
    #[must_use]
    pub fn new(buffer_size: usize, seq_base: u64) -> Self {
        let cap = buffer_size.max(1);
        let (tx, _rx) = broadcast::channel(DEFAULT_BROADCAST_CAPACITY);
        Self {
            inner: Arc::new(Mutex::new(BusInner {
                buffer: VecDeque::with_capacity(cap),
                buffer_capacity: cap,
                seq_base,
                last_seq: seq_base,
                dropped: HashMap::new(),
                labels: HashMap::new(),
                total_subscribers: 0,
                record_to_jobs: HashMap::new(),
            })),
            tx,
        }
    }

    /// Create an `EventBus` seeded with current Unix epoch milliseconds as `seq_base`,
    /// so reconnecting streams from a prior app session always detect `EventsGapReason::Restarted`.
    #[must_use]
    pub fn for_app_session() -> Self {
        let seq_base = u64::try_from(Utc::now().timestamp_millis().max(0)).unwrap_or(0);
        Self::new(DEFAULT_BUFFER_SIZE, seq_base)
    }

    /// Return the process-wide shared `EventBus`.
    #[must_use]
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<EventBus> = OnceLock::new();
        GLOBAL.get_or_init(Self::for_app_session)
    }

    /// Publish a strongly typed [`AppEvent`].
    ///
    /// Replayability follows [`AppEvent::is_replayable`] (`transcription.preview`,
    /// `internal.audio_level`, and `events.gap` are never placed in the replay ring buffer).
    pub fn publish_app_event(&self, event: AppEvent) -> BusEvent {
        self.publish_app_event_with_entries(event, Vec::new())
    }

    /// Publish a typed [`AppEvent`] tagged with extra `entry_ids` (e.g. a saved `record_id`).
    pub fn publish_app_event_with_entries(
        &self,
        event: AppEvent,
        mut entry_ids: Vec<String>,
    ) -> BusEvent {
        let event_type = event.event_type().to_owned();
        let replay = event.is_replayable();
        let serialized = serde_json::to_value(&event).unwrap_or_else(|_| json!({}));
        let data = serialized.get("data").cloned().unwrap_or_else(|| json!({}));
        extract_entry_ids(&data, &mut entry_ids);
        self.publish_internal(event_type, data, replay, Some(event), entry_ids)
    }

    /// Publish a raw event type + JSON data object.
    pub fn publish_raw(
        &self,
        event_type: impl Into<String>,
        data: Value,
        replay: bool,
    ) -> AutomationResult<BusEvent> {
        let event_type = event_type.into();
        if !data.is_object() {
            return Err(AutomationError::validation(
                "Event data must be a JSON object.",
            ));
        }
        let mut entry_ids = Vec::new();
        extract_entry_ids(&data, &mut entry_ids);
        Ok(self.publish_internal(event_type, data, replay, None, entry_ids))
    }

    fn publish_internal(
        &self,
        event_type: String,
        data: Value,
        replay: bool,
        app_event: Option<AppEvent>,
        entry_ids: Vec<String>,
    ) -> BusEvent {
        let bus_event = {
            let mut guard = self.inner.lock().expect("EventBus lock poisoned");
            guard.last_seq = guard.last_seq.saturating_add(1);
            let seq = guard.last_seq;

            // Link record_id -> job_id when `history.saved` arrives so deleting the record
            // also forgets its `transcription.completed` and `recording.*` replay entries.
            if event_type == "history.saved"
                && let Some(obj) = data.as_object()
                && let (Some(record_id), Some(job_id)) = (
                    obj.get("record_id").and_then(Value::as_str),
                    obj.get("job_id").and_then(Value::as_str),
                )
                && !record_id.is_empty()
                && !job_id.is_empty()
            {
                guard
                    .record_to_jobs
                    .entry(record_id.to_owned())
                    .or_default()
                    .push(job_id.to_owned());
            }

            let bus_event = BusEvent {
                id: new_event_id(),
                seq,
                event_type,
                time: now_iso_ms(),
                v: EVENT_SCHEMA_VERSION,
                data,
                app_event,
                entry_ids,
            };

            if replay {
                if guard.buffer.len() >= guard.buffer_capacity
                    && let Some(oldest) = guard.buffer.pop_front()
                {
                    let slot = guard.dropped.entry(oldest.event_type).or_insert(0);
                    *slot = (*slot).max(oldest.seq);
                }
                guard.buffer.push_back(bus_event.clone());
            }
            bus_event
        };

        // Best-effort broadcast; ignore error when there are no active receivers.
        let _ = self.tx.send(bus_event.clone());
        bus_event
    }

    /// Subscribe to live events with optional type filter and subscriber label.
    ///
    /// Dropping the returned [`EventSubscription`] automatically decrements the label count.
    #[must_use]
    pub fn subscribe(
        &self,
        types: Option<HashSet<String>>,
        label: impl Into<String>,
    ) -> EventSubscription {
        let label = label.into();
        let rx = self.tx.subscribe();
        {
            let mut guard = self.inner.lock().expect("EventBus lock poisoned");
            guard.total_subscribers += 1;
            if !label.is_empty() {
                *guard.labels.entry(label.clone()).or_insert(0) += 1;
            }
        }
        EventSubscription {
            inner: Arc::clone(&self.inner),
            rx,
            types,
            label,
        }
    }

    /// Active subscriber count (filtered by `label` when `Some`).
    #[must_use]
    pub fn subscriber_count(&self, label: Option<&str>) -> usize {
        let guard = self.inner.lock().expect("EventBus lock poisoned");
        match label {
            Some(l) if !l.is_empty() => guard.labels.get(l).copied().unwrap_or(0),
            _ => guard.total_subscribers,
        }
    }

    /// Snapshot of all active subscriber counts by label.
    #[must_use]
    pub fn subscriber_counts_by_label(&self) -> BTreeMap<String, usize> {
        let guard = self.inner.lock().expect("EventBus lock poisoned");
        guard
            .labels
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    /// Buffered events strictly after `seq` matching optional `types`, plus gap reason if any.
    ///
    /// Matches OpenWhisper's exact `EventBus.since()` semantics:
    /// - `seq == 0`: replay everything from this run; `Evicted` if any wanted type was dropped.
    /// - `seq_base <= seq <= last_seq` (and `seq > 0`): `Evicted` if `seq < max_dropped_for_wanted`.
    /// - Otherwise (`seq` from a prior run or future clock): replay everything from this run;
    ///   `Evicted` if anything was dropped this run, else `Restarted`.
    #[must_use]
    pub fn since(
        &self,
        seq: u64,
        types: Option<&HashSet<String>>,
    ) -> (Vec<BusEvent>, Option<EventsGapReason>) {
        let guard = self.inner.lock().expect("EventBus lock poisoned");
        let last = guard.last_seq;
        let base = guard.seq_base;
        let dropped = guard
            .dropped
            .iter()
            .filter(|(kind, _)| types.is_none_or(|wanted| wanted.contains(kind.as_str())))
            .map(|(_, &s)| s)
            .max()
            .unwrap_or(0);

        let (effective_seq, gap) = if seq > 0 && seq >= base && seq <= last {
            let g = if seq < dropped {
                Some(EventsGapReason::Evicted)
            } else {
                None
            };
            (seq, g)
        } else {
            let g = if seq > last {
                Some(EventsGapReason::Restarted)
            } else if dropped > 0 {
                Some(EventsGapReason::Evicted)
            } else if seq > 0 {
                Some(EventsGapReason::Restarted)
            } else {
                None
            };
            (0, g)
        };

        let events = guard
            .buffer
            .iter()
            .filter(|ev| {
                ev.seq > effective_seq
                    && types.is_none_or(|wanted| wanted.contains(ev.event_type.as_str()))
            })
            .cloned()
            .collect();

        (events, gap)
    }

    /// Return up to `limit` newest buffered events in chronological (oldest-first) order.
    #[must_use]
    pub fn recent(&self, limit: usize, types: Option<&HashSet<String>>) -> Vec<BusEvent> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.inner.lock().expect("EventBus lock poisoned");
        let matching: Vec<BusEvent> = guard
            .buffer
            .iter()
            .filter(|ev| types.is_none_or(|wanted| wanted.contains(ev.event_type.as_str())))
            .cloned()
            .collect();
        if matching.len() <= limit {
            matching
        } else {
            matching[matching.len() - limit..].to_vec()
        }
    }

    /// Current highest published sequence number (or `seq_base` if none published yet).
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.inner.lock().expect("EventBus lock poisoned").last_seq
    }

    /// Sequence base this bus started from.
    #[must_use]
    pub fn seq_base(&self) -> u64 {
        self.inner.lock().expect("EventBus lock poisoned").seq_base
    }

    /// Forget buffered replayable events associated with `entry_id` (`ARCHITECTURE.md` amendment 17).
    ///
    /// Called when a history entry or meeting is deleted so deleted text can never replay
    /// to a reconnecting SSE stream or `recent_events` caller. Removed events are recorded
    /// in the per-type `dropped` watermark so reconnecting clients receive `events.gap` (`evicted`)
    /// rather than deleted content.
    ///
    /// Also resolves any `job_id` previously linked to `entry_id` via `history.saved`, ensuring
    /// the associated `transcription.completed` event is forgotten alongside `history.saved`.
    pub fn forget_replayable_events(&self, entry_id: &str) -> usize {
        let entry_id = entry_id.trim();
        if entry_id.is_empty() {
            return 0;
        }
        let mut guard = self.inner.lock().expect("EventBus lock poisoned");
        let mut match_ids: HashSet<String> = HashSet::new();
        match_ids.insert(entry_id.to_owned());
        if let Some(linked_jobs) = guard.record_to_jobs.remove(entry_id) {
            for job_id in linked_jobs {
                match_ids.insert(job_id);
            }
        }

        let mut removed = 0usize;
        let mut retained = VecDeque::with_capacity(guard.buffer.len());
        while let Some(ev) = guard.buffer.pop_front() {
            let matches = match_ids.iter().any(|id| ev.matches_entry_id(id));
            if matches {
                let slot = guard.dropped.entry(ev.event_type).or_insert(0);
                *slot = (*slot).max(ev.seq);
                removed += 1;
            } else {
                retained.push_back(ev);
            }
        }
        guard.buffer = retained;
        removed
    }

    /// Forget all buffered replayable events (e.g. when clearing history).
    ///
    /// Sequence numbers keep monotonically increasing, and every cleared event type's
    /// watermark advances so reconnecting streams are notified of the gap.
    pub fn clear_replay_buffer(&self) {
        let mut guard = self.inner.lock().expect("EventBus lock poisoned");
        while let Some(ev) = guard.buffer.pop_front() {
            let slot = guard.dropped.entry(ev.event_type).or_insert(0);
            *slot = (*slot).max(ev.seq);
        }
        guard.record_to_jobs.clear();
    }
}

/// Active subscription handle to an [`EventBus`].
pub struct EventSubscription {
    inner: Arc<Mutex<BusInner>>,
    rx: broadcast::Receiver<BusEvent>,
    types: Option<HashSet<String>>,
    label: String,
}

impl EventSubscription {
    /// Receive the next matching event, returning `Err(lagged_count)` if the broadcast buffer overflowed,
    /// or `Ok(None)` if the bus was dropped.
    pub async fn recv(&mut self) -> Result<Option<BusEvent>, u64> {
        loop {
            match self.rx.recv().await {
                Ok(ev) => {
                    if self.wants(&ev) {
                        return Ok(Some(ev));
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => return Err(skipped),
                Err(broadcast::error::RecvError::Closed) => return Ok(None),
            }
        }
    }

    /// Non-blocking try_recv for matching events.
    pub fn try_recv(&mut self) -> Result<Option<BusEvent>, u64> {
        loop {
            match self.rx.try_recv() {
                Ok(ev) => {
                    if self.wants(&ev) {
                        return Ok(Some(ev));
                    }
                }
                Err(broadcast::error::TryRecvError::Empty)
                | Err(broadcast::error::TryRecvError::Closed) => return Ok(None),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => return Err(skipped),
            }
        }
    }

    /// Returns whether this subscription wants `event`.
    #[must_use]
    pub fn wants(&self, event: &BusEvent) -> bool {
        self.types
            .as_ref()
            .is_none_or(|wanted| wanted.contains(event.event_type.as_str()))
    }

    /// Subscriber label.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.total_subscribers = guard.total_subscribers.saturating_sub(1);
            if !self.label.is_empty()
                && let Some(count) = guard.labels.get_mut(&self.label)
            {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.labels.remove(&self.label);
                }
            }
        }
    }
}

fn extract_entry_ids(data: &Value, out: &mut Vec<String>) {
    if let Some(obj) = data.as_object() {
        for key in ["record_id", "meeting_id", "job_id", "entry_id"] {
            if let Some(id) = obj.get(key).and_then(Value::as_str)
                && !id.is_empty()
                && !out.iter().any(|existing| existing == id)
            {
                out.push(id.to_owned());
            }
        }
    }
}
