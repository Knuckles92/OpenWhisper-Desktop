//! Notes taken by the user's own assistant over MCP instead of the built-in note taker.

mod context;
mod patches;

pub use context::{ContextQuery, intelligence_context};
pub use patches::apply_external_ops;

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use ow_engine::CancellationToken;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::error::{MeetingError, MeetingResult};

const MAX_REQUESTS: usize = 4;
const MAX_REQUEST_CHARS: usize = 4_000;
pub(crate) const FINALIZATION_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) struct FinalOutcome {
    pub step_status: &'static str,
    pub message: String,
    pub run_repair: bool,
}

/// The dashboard reports how many changes were accepted, even on a partial failure.
#[derive(Debug, Serialize)]
pub struct NoteOutcome {
    pub ok: bool,
    pub applied: usize,
    pub rejected: usize,
    pub error: Option<String>,
}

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
    requests_closed: bool,
    finalization_started_at: String,
    finalization: Option<oneshot::Sender<FinalOutcome>>,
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
        if text.trim().is_empty() || text.chars().count() > MAX_REQUEST_CHARS {
            return Err(MeetingError::Validation(format!(
                "Enter a note request of 1 to {MAX_REQUEST_CHARS} characters."
            )));
        }
        let mut inner = self.lock();
        if inner.requests_closed || !inner.finalization_started_at.is_empty() {
            return Err(MeetingError::Busy(
                "The external assistant is finishing this meeting.".to_owned(),
            ));
        }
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

    /// The caller may hold another Arc while awaiting a note. Close the queue
    /// explicitly when capture ends so an absent assistant cannot strand it.
    pub(crate) fn close_requests(&self) {
        let mut inner = self.lock();
        inner.requests_closed = true;
        inner.requests.clear();
    }

    /// Arm the reply channel before advertising readiness, including to local
    /// clients that can answer synchronously. Never hold the lock across await.
    pub(crate) async fn finalize(
        &self,
        cancel: &CancellationToken,
        budget: Duration,
        ready: impl FnOnce(),
    ) -> FinalOutcome {
        let (reply, mut waiting) = oneshot::channel();
        {
            let mut inner = self.lock();
            if inner.last_seen_at.is_empty() {
                return FinalOutcome {
                    step_status: "skipped",
                    message: "No external MCP agent connected during this meeting.".to_owned(),
                    run_repair: false,
                };
            }
            inner.finalization_started_at = Utc::now().to_rfc3339();
            inner.finalization = Some(reply);
        }
        ready();
        let received = timeout(budget, async {
            while !cancel.is_canceled() {
                tokio::select! {
                    outcome = &mut waiting => return outcome.ok(),
                    () = sleep(Duration::from_millis(100)) => {}
                }
            }
            None
        })
        .await;
        let mut inner = self.lock();
        inner.finalization.take();
        // An answer may have won the lock just as the timeout expired.
        if let Some(outcome) = received.ok().flatten().or_else(|| waiting.try_recv().ok()) {
            return outcome;
        }
        FinalOutcome {
            step_status: "failed",
            message: if cancel.is_canceled() {
                "Final insights were interrupted. Live insights and transcript were kept."
                    .to_owned()
            } else {
                format!(
                    "Timed out waiting for the external MCP agent after {}s. Live insights and transcript were kept.",
                    budget.as_secs()
                )
            },
            run_repair: true,
        }
    }

    fn settle(&self, outcome: FinalOutcome) -> bool {
        self.lock()
            .finalization
            .take()
            .is_some_and(|sender| sender.send(outcome).is_ok())
    }

    /// Accept exactly one response for a currently waiting meeting.
    pub fn complete_finalization(&self, failed: bool, message: &str, run_repair: bool) -> bool {
        self.settle(FinalOutcome {
            step_status: if failed { "failed" } else { "done" },
            message: message.trim().chars().take(500).collect(),
            run_repair,
        })
    }

    pub fn skip_finalization(&self) -> bool {
        self.settle(FinalOutcome {
            step_status: "skipped",
            message: "Skipped waiting for the external MCP agent. Live insights and transcript were kept.".to_owned(),
            run_repair: true,
        })
    }

    #[must_use]
    pub fn status(&self) -> Value {
        let inner = self.lock();
        json!({
            "mode": "external_mcp",
            "connected": !inner.last_seen_at.is_empty(),
            "agent_name": inner.agent_name,
            "last_seen_at": inner.last_seen_at,
            "awaiting_finalization": inner.finalization.as_ref().is_some_and(|sender| !sender.is_closed()),
            "finalization_started_at": inner.finalization_started_at,
            "finalization_timeout_s": FINALIZATION_TIMEOUT.as_secs(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ow_engine::CancellationSource;

    #[test]
    fn external_note_queue_limits_use_characters_and_release_completed_slots() {
        let notes = ExternalNotes::default();
        assert!(notes.ask("   ").is_err());
        assert!(notes.ask(&"é".repeat(4001)).is_err());
        let (id, _) = notes.ask(&"é".repeat(4000)).unwrap();
        for _ in 1..4 {
            let _ = notes.ask("Check dates").unwrap();
        }
        assert!(notes.ask("Over limit").is_err());
        assert!(notes.complete(
            &id,
            NoteOutcome {
                ok: true,
                applied: 1,
                rejected: 0,
                error: None
            }
        ));
        assert!(notes.ask("One more").is_ok());
        notes.close_requests();
        assert!(notes.ask("Meeting ended").is_err());
    }

    #[tokio::test]
    async fn waiting_requires_an_agent_and_only_accepts_one_result() {
        let notes = ExternalNotes::default();
        let token = CancellationToken::none();
        assert!(!notes.skip_finalization());
        let no_agent = notes
            .finalize(&token, FINALIZATION_TIMEOUT, || panic!("no agent"))
            .await;
        assert_eq!(no_agent.step_status, "skipped");
        notes.seen("Scribe");
        let outcome = notes
            .finalize(&token, FINALIZATION_TIMEOUT, || {
                assert_eq!(notes.status()["awaiting_finalization"], true);
                assert!(notes.ask("Too late").is_err());
                assert!(notes.complete_finalization(true, "Server offline", false));
                assert!(!notes.skip_finalization());
                assert!(!notes.complete_finalization(false, "Retry", true));
            })
            .await;
        assert_eq!(outcome.step_status, "failed");
        assert_eq!(outcome.message, "Server offline");
        assert!(!outcome.run_repair);
        assert_eq!(notes.status()["awaiting_finalization"], false);
    }

    #[tokio::test]
    async fn cancellation_and_timeout_clear_the_waiter_and_keep_live_notes() {
        for shutdown in [true, false] {
            let notes = ExternalNotes::default();
            notes.seen("Scribe");
            let source = CancellationSource::new();
            let budget = if shutdown {
                FINALIZATION_TIMEOUT
            } else {
                Duration::from_millis(10)
            };
            let token = source.token();
            let wait = notes.finalize(&token, budget, || {
                if shutdown {
                    source.cancel();
                }
            });
            let outcome = timeout(Duration::from_secs(1), wait).await.unwrap();
            assert_eq!(outcome.step_status, "failed");
            assert_eq!(outcome.message.contains("Timed out"), !shutdown);
            assert!(outcome.run_repair);
            assert_eq!(notes.status()["awaiting_finalization"], false);
            assert!(!notes.complete_finalization(false, "Late", true));
        }
    }
}
