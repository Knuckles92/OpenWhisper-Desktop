//! The OpenWhisper stream operation sends 16 kHz PCM once per update. A
//! complete line can be revised by ID, or an engine can finish successive
//! utterances. A final request can have no samples (flush the lookahead).
use std::collections::HashMap;
use std::sync::Arc;

use ow_engine::EngineError;
use ow_engine::backend::SpeechBackend;
use ow_engine::native_preview::{NativeStream, StreamUpdate};
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct HostStreams {
    // Owned by one connection. The same session name on a second socket
    // always opens a new proxy on the serialized speech worker.
    sessions: HashMap<String, Box<dyn NativeStream>>,
}

impl HostStreams {
    pub(crate) fn cancel(&mut self, key: &str) {
        self.sessions.remove(key);
    }

    pub(crate) async fn push(
        &mut self,
        backend: &Arc<dyn SpeechBackend>,
        key: &str,
        samples: Vec<f32>,
        finish: bool,
        language: &str,
    ) -> Result<Vec<Value>, String> {
        let mut session = if let Some(session) = self.sessions.remove(key) {
            session
        } else {
            // Each session holds native model resources until cancel, finish
            // or disconnect. Leave room for multiple microphone and output channels.
            if self.sessions.len() >= 8 {
                return Err("Too many open speech streams on this connection".to_owned());
            }
            backend
                .open_stream(backend.runtime_info().generation)
                .ok_or_else(|| "The host's engine has no live stream".to_owned())?
        };
        let language = language.to_owned();
        // Never block a WebSocket executor waiting for a native decoder.
        // A failed or abandoned job drops its proxy and releases its decoder.
        let (session, events) = tokio::task::spawn_blocking(move || {
            let update = session
                .push_for_peer(samples, finish, &language)
                .map_err(|e| e.to_string())?;
            let events = events(update);
            Ok::<_, String>((session, events))
        })
        .await
        .map_err(|err| err.to_string())??;
        if !finish {
            self.sessions.insert(key.to_owned(), session);
        }
        Ok(events)
    }
}

fn events(update: StreamUpdate) -> Vec<Value> {
    if let Some(utterances) = update.utterances {
        return utterances
            .into_iter()
            .map(|event| {
                let words: Vec<_> = event
                    .words
                    .into_iter()
                    .map(|word| {
                        json!({
                            "text":word.text, "start":word.start_s, "end":word.end_s,
                        })
                    })
                    .collect();
                json!({"text":event.text, "words":words, "end":event.end_s, "final":event.is_final})
            })
            .collect();
    }
    vec![json!({
        "id":"stream", "text":update.display(), "start":0.,
        "end":update.received_ms as f64 / 1000., "final":update.is_final,
    })]
}

/// Equivalent to Python's NativePreviewLedger. IDs denote replaceable lines.
/// Unnumbered events replace the current hypothesis until a final commits it.
#[derive(Default)]
pub(crate) struct Revisions {
    lines: Vec<Line>,
    committed: String,
    partial: String,
}

struct Line {
    id: Value,
    text: String,
    start: f64,
    final_line: bool,
}

impl Revisions {
    pub(crate) fn apply(
        &mut self,
        response: Value,
        finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        let invalid =
            || EngineError::Inference("Invalid live preview from the paired computer".into());
        let events = response["events"].as_array().ok_or_else(invalid)?;
        // Only the end time in the flush itself can prove the decoder heard
        // the whole recording. Missing metadata forces a normal final decode.
        let mut received_ms = -1;
        let mut confirmed_line_ms = -1;
        for event in events {
            let text = event["text"].as_str().ok_or_else(invalid)?.trim();
            let is_final = event["final"].as_bool().unwrap_or(false);
            if (!finish || is_final)
                && let Some(end) = event["end"].as_f64().filter(|s| *s >= 0.)
            {
                let ms = (end * 1000.).round() as i64;
                received_ms = received_ms.max(ms);
                if event.get("id").is_some() {
                    confirmed_line_ms = confirmed_line_ms.max(ms);
                }
            }
            if let Some(id) = event.get("id") {
                let line = Line {
                    id: id.clone(),
                    text: text.to_owned(),
                    start: event["start"].as_f64().unwrap_or_default(),
                    final_line: is_final,
                };
                if let Some(previous) = self.lines.iter_mut().find(|l| l.id == *id) {
                    *previous = line;
                } else {
                    self.lines.push(line);
                }
            } else if is_final {
                append(&mut self.committed, text);
                self.partial.clear();
            } else {
                self.partial = text.to_owned();
            }
        }
        let (mut committed, mut tentative) = (String::new(), String::new());
        if self.lines.is_empty() {
            committed.clone_from(&self.committed);
            tentative.clone_from(&self.partial);
        } else {
            self.lines.sort_by(|a, b| a.start.total_cmp(&b.start));
            for line in &self.lines {
                if tentative.is_empty() && line.final_line {
                    append(&mut committed, &line.text);
                } else {
                    append(&mut tentative, &line.text);
                }
            }
            if finish {
                received_ms = if self.lines.iter().all(|line| line.final_line) {
                    confirmed_line_ms
                } else {
                    -1
                };
            }
        }
        if finish && !tentative.is_empty() {
            received_ms = -1;
        }
        if !committed.is_empty() && !tentative.is_empty() {
            tentative.insert(0, ' ');
        }
        Ok(StreamUpdate {
            committed,
            tentative,
            received_ms,
            is_final: finish,
            utterances: None,
        })
    }
}

fn append(dst: &mut String, text: &str) {
    if !text.is_empty() {
        if !dst.is_empty() {
            dst.push(' ');
        }
        dst.push_str(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_lines_replace_text_in_time_order_and_require_a_confirmed_final() {
        let mut ledger = Revisions::default();
        let update = ledger
            .apply(
                json!({"events":[
                    {"id":"b","start":2,"text":" four "},
                    {"id":"a","start":0,"text":"One two","final":true},
                    {"id":"b","start":2,"text":"three"}
                ]}),
                false,
            )
            .unwrap();
        assert_eq!(update.committed, "One two");
        assert_eq!(update.display(), "One two three");
        let last = ledger
            .apply(
                json!({"events":[
                    {"id":"b","start":2,"end":31.123,"text":"three.","final":true}
                ]}),
                true,
            )
            .unwrap();
        assert_eq!(last.received_ms, 31123);
        assert!(last.is_final);
        assert_eq!(last.display(), "One two three.");
        assert_eq!(
            ledger
                .apply(json!({"events":[]}), true)
                .unwrap()
                .received_ms,
            -1
        );
        assert_eq!(
            ledger
                .apply(
                    json!({"events":[
                        {"id":"b","end":31.123,"text":"unconfirmed","final":false}
                    ]}),
                    true
                )
                .unwrap()
                .received_ms,
            -1
        );
        assert!(
            ledger
                .apply(json!({"text":"not an event list"}), true)
                .is_err()
        );
    }

    #[test]
    fn python_native_utterances_replace_guesses_and_keep_completed_words() {
        let mut ledger = Revisions::default();
        let update = ledger
            .apply(
                json!({"events":[
                    {"text":" go left "}, {"text":" go right ", "final":true}, {"text":"on main"}
                ]}),
                false,
            )
            .unwrap();
        assert_eq!(update.committed, "go right");
        assert_eq!(update.display(), "go right on main");
        let last = ledger
            .apply(
                json!({"events":[
                    {"text":"on Main Street.", "end":3.562, "final":true},
                    {"text":"discard me"}, {"text":" ", "final":true}
                ]}),
                true,
            )
            .unwrap();
        assert_eq!(last.display(), "go right on Main Street.");
        assert_eq!(last.received_ms, 3562);
        assert!(last.tentative.is_empty());
        let partial = ledger
            .apply(
                json!({"events":[
                    {"text":"unfinished", "end":32.5, "final":false}
                ]}),
                true,
            )
            .unwrap();
        assert_eq!(partial.received_ms, -1);
    }
}
