//! Proxy used only by the preview worker. Every request belongs to the
//! connection that opened the decoder, including a late cancel after stop.
use super::{BackendCmd, RemoteSpeechBackend, map_remote_err};
use crate::client::RemoteConnection;
use crate::stream::Revisions;
use ow_engine::EngineError;
use ow_engine::native_preview::{NativeStream, StreamUpdate};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use tokio::sync::mpsc::UnboundedSender;

pub(super) struct Request {
    generation: u64,
    session: u64,
    operation: Operation,
    recording_id: Option<uuid::Uuid>,
}

enum Operation {
    Push {
        pcm: Vec<f32>,
        finish: bool,
        cancel: ow_engine::CancellationToken,
        reply: mpsc::Sender<Result<Value, EngineError>>,
    },
    Cancel,
}

impl Request {
    pub(super) fn dispatch(
        self,
        generation: u64,
        conn: Option<&Arc<RemoteConnection>>,
        recording: Option<&super::recording::Reservation>,
        activity: tokio::sync::watch::Sender<super::AudioMark>,
    ) {
        // A preview worker can outlive its capture. Let it close its own stream,
        // but never send a late batch under the next recording's reservation.
        let allowed = matches!(self.operation, Operation::Cancel)
            || match (self.recording_id, recording) {
                (Some(id), Some(current)) => current.matches(id) && current.allows_audio(),
                (None, None) => true,
                _ => false,
            };
        let current = conn.filter(|c| allowed && self.generation == generation && c.alive());
        let Some(conn) = current.cloned() else {
            if let Operation::Push { reply, .. } = self.operation {
                let _ = reply.send(Err(EngineError::Canceled));
            }
            return;
        };
        // Keep the link worker responsive to disconnects and durable jobs
        // while the host is decoding. Never retry a preview on another socket.
        let mut operation = self.operation;
        if let (Operation::Push { cancel, .. }, Some(recording)) = (&mut operation, recording) {
            *cancel = recording.link(cancel);
        }
        tokio::spawn(async move {
            let session = format!("dictation-preview-{}", self.session);
            match operation {
                Operation::Push {
                    pcm,
                    finish,
                    reply,
                    cancel,
                } => {
                    let fields = json!({"session":session,"finish":finish,"language":"auto"});
                    let result =
                        super::audio::send(&conn, &activity, "stream", fields, &pcm, &cancel).await;
                    let _ = reply.send(result.map_err(map_remote_err));
                }
                Operation::Cancel => {
                    let _ = conn
                        .request("cancel_stream", json!({"session":session}), &[], None)
                        .await;
                }
            }
        });
    }
}

struct Proxy {
    tx: UnboundedSender<BackendCmd>,
    generation: u64,
    session: u64,
    recording_id: Option<uuid::Uuid>,
    revisions: Revisions,
    cancel: ow_engine::CancellationToken,
    active: bool,
    closed: bool,
}

impl RemoteSpeechBackend {
    pub(super) fn preview_stream(&self, generation: u64) -> Option<Box<dyn NativeStream>> {
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !meta.connected()
            || meta.info.generation != generation
            || !meta.capabilities.native_streaming
        {
            return None;
        }
        let recording_id = meta.recording_id;
        drop(meta);
        let tx = self
            .cmd_tx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        Some(Box::new(Proxy {
            tx,
            generation,
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            recording_id,
            revisions: Revisions::default(),
            cancel: ow_engine::CancellationToken::none(),
            active: false,
            closed: false,
        }))
    }
}

impl Proxy {
    fn send(&self, operation: Operation) -> Result<(), EngineError> {
        self.tx
            .send(BackendCmd::Stream(Request {
                generation: self.generation,
                session: self.session,
                operation,
                recording_id: self.recording_id,
            }))
            .map_err(|_| EngineError::WorkerDisconnected)
    }
}

impl NativeStream for Proxy {
    fn set_cancellation_token(&mut self, cancel: ow_engine::CancellationToken) {
        self.cancel = cancel;
    }

    fn push(&mut self, pcm: Vec<f32>, finish: bool) -> Result<StreamUpdate, EngineError> {
        if self.closed {
            return Err(EngineError::Canceled);
        }
        let (reply, rx) = mpsc::channel();
        // An interrupted stream cannot resume halfway through a recording.
        self.closed = true;
        self.send(Operation::Push {
            pcm,
            finish,
            reply,
            cancel: self.cancel.clone(),
        })?;
        self.active = true;
        let response = rx.recv().map_err(|_| EngineError::WorkerDisconnected)??;
        let update = self.revisions.apply(response, finish)?;
        self.closed = finish;
        self.active = !finish;
        Ok(update)
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        if self.active {
            let _ = self.send(Operation::Cancel);
        }
    }
}
