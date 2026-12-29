//! A capture reserves its paired host before any preview or final audio.
//! Begin, reconnect, speech requests and end all use the same worker queue.
use super::{BackendCmd, RemoteConnection, RemoteSpeechBackend, map_remote_err};
use crate::RemoteError;
use ow_engine::backend::{RecognitionSupport, SpeechBackend, TranscribeOptions};
use ow_engine::{CancellationSource, CancellationToken, EngineError, Transcript};
use std::cell::Cell;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;

const CLAIM_TIMEOUT: Duration = Duration::from_millis(750);

/// Owned from microphone start through persistence. Dropping the handle is
/// nonblocking, including when the start reply is still in flight.
pub struct RemoteRecording {
    backend: Arc<RemoteSpeechBackend>,
    id: Uuid,
    closed: CancellationSource,
    reply: mpsc::Receiver<Result<(), EngineError>>,
    deadline: Instant,
    retry_allowed: Cell<bool>,
}

impl Drop for RemoteRecording {
    fn drop(&mut self) {
        self.closed.cancel();
        self.backend
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recording_id
            .take_if(|id| *id == self.id);
        let _ = self.backend.send_cmd(BackendCmd::EndRecording(self.id));
    }
}

pub(super) struct Begin {
    id: Uuid,
    closed: CancellationSource,
    deadline: Instant,
    reply: mpsc::Sender<Result<(), EngineError>>,
    notify: Box<dyn FnOnce(String) + Send>,
}

impl RemoteSpeechBackend {
    /// Do not hold up the microphone or shortcut thread for a network round trip.
    pub fn reserve_recording(
        self: &Arc<Self>,
        notify: impl FnOnce(String) + Send + 'static,
    ) -> RemoteRecording {
        let (tx, reply) = mpsc::channel();
        let recording = RemoteRecording {
            backend: self.clone(),
            id: Uuid::new_v4(),
            closed: CancellationSource::new(),
            deadline: Instant::now() + CLAIM_TIMEOUT,
            retry_allowed: Cell::new(false),
            reply,
        };
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recording_id = Some(recording.id);
        let _ = self.send_cmd(BackendCmd::BeginRecording(Begin {
            id: recording.id,
            closed: recording.closed.clone(),
            deadline: recording.deadline,
            reply: tx,
            notify: Box::new(notify),
        }));
        recording
    }
}

fn busy() -> EngineError {
    EngineError::Busy("The remote speech connection is busy. Try again shortly.".into())
}

impl RemoteRecording {
    /// Called once on the stop worker after the local WAV is safe. Only retry
    /// the connection, never a request that may already have reached the host.
    /// A delayed result must not be pasted into a potentially different window.
    pub fn prepare_decode(
        &self,
        cancel: &CancellationToken,
        allow_reconnect: bool,
        progress: impl FnMut(&str),
    ) -> Result<bool, EngineError> {
        let tick = Duration::from_millis(25);
        loop {
            cancel.check()?;
            if self.closed.is_canceled() {
                return Err(EngineError::NotLoaded("The speech pairing changed.".into()));
            }
            match self.reply.recv_timeout(tick) {
                Ok(result) => {
                    result?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(EngineError::WorkerDisconnected);
                }
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() > self.deadline => {
                    return Err(busy());
                }
                Err(_) => {}
            }
        }
        let recovered = if allow_reconnect && !self.backend.connected() {
            self.reconnect(cancel, progress)?;
            true
        } else {
            false
        };
        self.retry_allowed.set(allow_reconnect);
        Ok(recovered)
    }

    /// Only the saved ordinary dictation may be sent once more, and only if
    /// the host explicitly refused to start. Let the owner suppress delivery
    /// on recovery. A second refusal or a lost reply goes straight to History.
    pub fn recover_refused_dictation(
        &self,
        failure: EngineError,
        options: &TranscribeOptions,
        samples: impl FnOnce() -> Vec<f32>,
        progress: impl FnMut(&str),
    ) -> Result<Transcript, EngineError> {
        if !self.retry_allowed.replace(false) || !matches!(failure, EngineError::RemoteReloading(_))
        {
            return Err(failure);
        }
        // Unloading or replacing the pairing ends this reservation and
        // cancels the token before another socket can be used. The worker
        // reclaims the same recording ID before marking a reconnect ready.
        let mut retry = options.clone();
        retry.cancel = retry.cancel.linked(&self.closed);
        self.reconnect(&retry.cancel, progress)?;
        retry.cancel.check()?;
        if self.backend.capabilities().recognition_support != RecognitionSupport::Model {
            retry.phrases.clear();
        }
        self.backend.transcribe(&samples(), &retry, None)
    }

    fn reconnect(
        &self,
        cancel: &CancellationToken,
        mut progress: impl FnMut(&str),
    ) -> Result<(), EngineError> {
        let tick = Duration::from_millis(25);
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut attempts = 0;
        for delay in [0, 1, 2] {
            let due = Instant::now() + Duration::from_secs(delay);
            loop {
                cancel.check()?;
                if self.closed.is_canceled() {
                    return Err(EngineError::NotLoaded("The speech pairing changed.".into()));
                }
                if self.backend.connected() {
                    return Ok(());
                }
                if Instant::now() >= deadline
                    || (Instant::now() >= due && !self.backend.reconnecting())
                {
                    break;
                }
                std::thread::sleep(tick);
            }
            if Instant::now() >= deadline {
                break;
            }
            attempts += 1;
            progress(&format!("Retrying connection ({attempts}/3)..."));
            cancel.check()?;
            self.backend.retry_connection(true);
            while self.backend.reconnecting() && Instant::now() < deadline {
                cancel.check()?;
                std::thread::sleep(tick);
            }
            if self.backend.connected() {
                return Ok(());
            }
        }
        Err(EngineError::NotLoaded(format!(
            "Remote engine unavailable after {attempts} reconnect attempts. {}",
            self.backend.link_status().detail
        )))
    }
}

/// Worker-side state. Keep refusals until End so even a queued preview cannot
/// send audio. An older host may decode without reservation messages.
pub(super) struct Reservation {
    id: Uuid,
    closed: CancellationSource,
    accepted: bool,
    tracked: bool,
}

impl Begin {
    pub(super) async fn run(self, conn: Option<&Arc<RemoteConnection>>) -> Reservation {
        let mut reservation = Reservation {
            id: self.id,
            closed: self.closed,
            accepted: false,
            tracked: false,
        };
        let result = reservation.claim(conn, self.deadline).await;
        reservation.accepted = result.is_ok();
        if let Err(err) = &result
            && !reservation.closed.is_canceled()
        {
            (self.notify)(format!("{err} — recording locally"));
        }
        let _ = self.reply.send(result);
        reservation
    }
}

impl Reservation {
    async fn claim(
        &mut self,
        conn: Option<&Arc<RemoteConnection>>,
        deadline: Instant,
    ) -> Result<(), EngineError> {
        if self.closed.is_canceled() {
            return Err(EngineError::Canceled);
        }
        let Some(conn) = conn.filter(|c| c.alive()) else {
            return Err(EngineError::NotLoaded(
                "Remote engine is not connected".into(),
            ));
        };
        if conn.tracks_recording {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(busy)?;
            conn.recording_activity_with_timeout(
                "recording_begin",
                &self.id.simple().to_string(),
                remaining,
            )
            .await
            .map_err(map_remote_err)?;
            self.tracked = true;
        }
        Ok(())
    }

    pub(super) fn link(&self, cancel: &CancellationToken) -> CancellationToken {
        cancel.linked(&self.closed)
    }

    pub(super) fn allows_audio(&self) -> bool {
        self.accepted && !self.closed.is_canceled()
    }

    pub(super) fn matches(&self, id: Uuid) -> bool {
        self.id == id
    }

    pub(super) async fn reclaim(&self, conn: &RemoteConnection) -> Result<(), RemoteError> {
        if self.tracked
            && self.allows_audio()
            && conn
                .ready()
                .pointer("/engine/available")
                .and_then(|v| v.as_bool())
                == Some(true)
        {
            if !conn.tracks_recording {
                return Err(RemoteError::ConnectionLost {
                    sent: false,
                    message: "The host no longer supports recording reservations.".into(),
                });
            }
            conn.recording_activity("recording_begin", &self.id.simple().to_string())
                .await?;
        }
        Ok(())
    }

    pub(super) async fn end(self, conn: Option<&Arc<RemoteConnection>>) {
        self.closed.cancel();
        if self.tracked
            && let Some(conn) = conn.filter(|c| c.alive())
            && conn
                .recording_activity("recording_end", &self.id.simple().to_string())
                .await
                .is_err()
        {
            conn.close();
        }
    }
}
