//! Public meeting event forwarder (`services/automation/meeting_events.py`).
//!
//! Turns internal meeting engine events (`status`, `segments`, `ended`, `voice_command`)
//! into sanitized public `meeting.*` events on [`EventBus`], stripping all private fields
//! (guest links, retry generations, raw ASR channel metadata, capture errors) and remembering
//! the last 32 announced meetings so pause/resume cycles do not re-emit `meeting.started`.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::{Map, Value, json};

use crate::hooks::event_bus::EventBus;

/// Maximum number of meeting IDs remembered as already announced (`meeting.started`).
pub const MAX_ANNOUNCED_MEETINGS: usize = 32;

/// Stateful meeting-event forwarder matching `services/automation/meeting_events.py`.
#[derive(Debug, Default)]
pub struct MeetingEventForwarder {
    announced: Mutex<VecDeque<String>>,
}

impl MeetingEventForwarder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear remembered announced meeting IDs.
    pub fn clear(&self) {
        self.announced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Forward one internal meeting engine event to `bus` if it maps to a public `meeting.*` event.
    pub fn forward(&self, bus: &EventBus, kind: &str, payload: &Value, meeting_id: &str) {
        let Some(obj) = payload.as_object() else {
            return;
        };
        let resolved_id = if !meeting_id.is_empty() {
            meeting_id.to_owned()
        } else {
            obj.get("meeting_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        if resolved_id.is_empty() {
            return;
        }

        match kind {
            "status" => self.handle_status(bus, obj, &resolved_id),
            "segments" => self.handle_segments(bus, obj, &resolved_id),
            "ended" => self.handle_ended(bus, obj, &resolved_id),
            "voice_command" => self.handle_voice_command(bus, obj, &resolved_id),
            _ => {}
        }
    }

    fn handle_status(&self, bus: &EventBus, obj: &Map<String, Value>, meeting_id: &str) {
        let Some(status) = obj.get("status").and_then(Value::as_str) else {
            return;
        };
        if !matches!(status, "active" | "paused") {
            return;
        }
        let newly_announced = {
            let mut guard = self
                .announced
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.iter().any(|id| id == meeting_id) {
                false
            } else {
                if guard.len() >= MAX_ANNOUNCED_MEETINGS {
                    guard.pop_front();
                }
                guard.push_back(meeting_id.to_owned());
                true
            }
        };
        if !newly_announced {
            return;
        }
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let _ = bus.publish_raw(
            "meeting.started",
            json!({
                "meeting_id": meeting_id,
                "title": title,
            }),
            true,
        );
    }

    fn handle_segments(&self, bus: &EventBus, obj: &Map<String, Value>, meeting_id: &str) {
        let Some(items) = obj.get("items").and_then(Value::as_array) else {
            return;
        };
        let mut sanitized = Vec::new();
        for item in items {
            let Some(row) = item.as_object() else {
                continue;
            };
            let Some(text) = row.get("text").and_then(Value::as_str) else {
                continue;
            };
            let trimmed_text = text.trim();
            if trimmed_text.is_empty() {
                continue;
            }
            let seg_id = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    row.get("segment_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_owned();
            let speaker = row
                .get("speaker")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    row.get("speaker_participant_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_owned();
            let mut seg = Map::new();
            seg.insert("segment_id".to_owned(), Value::String(seg_id));
            seg.insert("speaker".to_owned(), Value::String(speaker));
            seg.insert("text".to_owned(), Value::String(trimmed_text.to_owned()));
            if let Some(start) = strict_finite_number(row.get("start_s")) {
                seg.insert("start_s".to_owned(), json!(round_3(start)));
            }
            if let Some(end) = strict_finite_number(row.get("end_s")) {
                seg.insert("end_s".to_owned(), json!(round_3(end)));
            }
            sanitized.push(Value::Object(seg));
        }
        if sanitized.is_empty() {
            return;
        }
        let _ = bus.publish_raw(
            "meeting.segments",
            json!({
                "meeting_id": meeting_id,
                "segments": sanitized,
            }),
            true,
        );
    }

    fn handle_ended(&self, bus: &EventBus, obj: &Map<String, Value>, meeting_id: &str) {
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ended");
        let _ = bus.publish_raw(
            "meeting.ended",
            json!({
                "meeting_id": meeting_id,
                "status": status,
            }),
            true,
        );
    }

    fn handle_voice_command(&self, bus: &EventBus, obj: &Map<String, Value>, meeting_id: &str) {
        let Some(cmd) = obj
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let _ = bus.publish_raw(
            "meeting.voice_command",
            json!({
                "meeting_id": meeting_id,
                "command": cmd,
            }),
            true,
        );
    }
}

fn strict_finite_number(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if v.is_boolean() {
        return None;
    }
    let f = v.as_f64()?;
    f.is_finite().then_some(f)
}

fn round_3(val: f64) -> f64 {
    let r = (val * 1000.0).round_ties_even() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}
