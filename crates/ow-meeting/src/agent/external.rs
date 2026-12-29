//! Notes taken by the user's own assistant over MCP instead of the built-in note taker.

use std::collections::VecDeque;
use std::sync::Mutex;

use chrono::Utc;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::error::{MeetingError, MeetingResult};

const MAX_REQUESTS: usize = 8;

/// How a request ended: `Err` carries the assistant's reason.
pub type NoteOutcome = Result<(), String>;

struct NoteRequest {
    id: String,
    text: String,
    created_at: String,
    done: oneshot::Sender<NoteOutcome>,
}

#[derive(Default)]
struct Inner {
    agent_name: String,
    last_seen_at: String,
    requests: VecDeque<NoteRequest>,
}

/// One meeting's assistant: when it was last seen, and what it has been asked to do.
#[derive(Default)]
pub struct ExternalNotes {
    inner: Mutex<Inner>,
}

impl ExternalNotes {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Record that the assistant is working on this meeting.
    pub fn seen(&self, agent_name: &str) {
        let mut inner = self.lock();
        inner.last_seen_at = Utc::now().to_rfc3339();
        if !agent_name.trim().is_empty() {
            inner.agent_name = agent_name.trim().chars().take(80).collect();
        }
    }

    /// Queue a request from the user. The receiver hears how it ended.
    pub fn ask(&self, text: &str) -> MeetingResult<(String, oneshot::Receiver<NoteOutcome>)> {
        let mut inner = self.lock();
        if inner.requests.len() >= MAX_REQUESTS {
            return Err(MeetingError::Busy(
                "Your assistant already has several requests waiting.".to_owned(),
            ));
        }
        let id = format!("nreq_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let (done, waiting) = oneshot::channel();
        inner.requests.push_back(NoteRequest {
            id: id.clone(),
            text: text.trim().to_owned(),
            created_at: Utc::now().to_rfc3339(),
            done,
        });
        Ok((id, waiting))
    }

    /// Finish a request. `false` when it is not waiting.
    pub fn complete(&self, id: &str, outcome: NoteOutcome) -> bool {
        let mut inner = self.lock();
        let Some(at) = inner.requests.iter().position(|r| r.id == id) else {
            return false;
        };
        if let Some(request) = inner.requests.remove(at) {
            // Nobody may be waiting any more.
            let _ = request.done.send(outcome);
        }
        true
    }

    #[must_use]
    pub fn status(&self) -> Value {
        let inner = self.lock();
        json!({
            "mode": "external_mcp",
            "connected": !inner.last_seen_at.is_empty(),
            "agent_name": inner.agent_name,
            "last_seen_at": inner.last_seen_at,
            "pending_note_requests": inner
                .requests
                .iter()
                .map(|r| json!({
                    "request_id": r.id,
                    "text": r.text,
                    "created_at": r.created_at,
                }))
                .collect::<Vec<_>>(),
        })
    }
}
