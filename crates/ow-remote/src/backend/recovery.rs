//! Connection liveness and retry scheduling. Never keep or resend speech here.
use super::{BackendCmd, RemoteSpeechBackend, SharedBackendMeta};
use crate::{RemoteError, client::RemoteConnection};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

#[derive(Default)]
pub(super) struct Recovery {
    failures: usize,
    due: Option<Instant>,
    connecting: bool,
}

impl Recovery {
    pub(super) fn failed(&mut self, retry: bool) {
        const DELAYS: [u64; 5] = [2, 5, 15, 30, 60];
        self.connecting = false;
        self.due = retry.then(|| {
            let delay = DELAYS[self.failures];
            self.failures = (self.failures + 1).min(DELAYS.len() - 1);
            Instant::now() + Duration::from_secs(delay)
        });
    }

    pub(super) fn retry_after(&self) -> Option<Duration> {
        self.due
            .map(|at| at.saturating_duration_since(Instant::now()))
    }
}

pub(super) fn transient(err: &RemoteError) -> bool {
    matches!(
        err,
        RemoteError::Unreachable { .. }
            | RemoteError::WebSocket(_)
            | RemoteError::Timeout(_)
            | RemoteError::ConnectionLost { .. }
            | RemoteError::Busy { .. }
            | RemoteError::HttpRejected {
                status: 408 | 429 | 500..=599,
                ..
            }
    )
}

/// One listener per desktop controller. A revision distinguishes a changed
/// speech session from a latency update on the same socket.
impl RemoteSpeechBackend {
    #[must_use]
    pub fn link_updates(&self) -> watch::Receiver<u64> {
        self.changes.clone()
    }

    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recovery
            .retry_after()
    }

    #[must_use]
    pub fn reconnecting(&self) -> bool {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recovery
            .connecting
    }

    /// Dispatch at most one background handshake. Unpairing holds the same
    /// lock through unload so a queued attempt cannot resurrect an old host.
    pub fn retry_connection(&self, immediate: bool) {
        let guard = self
            .pairing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((pairing, token)) = guard.as_ref() else {
            return;
        };
        let options = self
            .connect_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut m = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(delay) = m.recovery.retry_after() else {
            return;
        };
        if (!immediate && !delay.is_zero()) || m.connected() {
            return;
        }
        if self
            .send_cmd(BackendCmd::Connect {
                pairing: pairing.clone(),
                token: token.clone(),
                options,
                reply: None,
            })
            .is_ok()
        {
            m.recovery.due = None;
            m.recovery.connecting = true;
        }
    }
}

pub(super) fn disconnected(meta: &Mutex<SharedBackendMeta>, detail: String) {
    let mut m = meta
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    m.info.state = ow_engine::backend::ReadyState::Offline;
    m.info.active_device = None;
    m.info.device_info = detail.clone();
    m.last_error = detail;
    m.connection = std::sync::Weak::new();
    m.recovery.failed(true);
}

/// Wait without polling or opening a second socket. The transport retains
/// a notification even when a pong or close arrives during transcription.
pub(super) async fn next_command(
    rx: &mut mpsc::UnboundedReceiver<BackendCmd>,
    connection: &mut Option<Arc<RemoteConnection>>,
    meta: &Mutex<SharedBackendMeta>,
    changes: &watch::Sender<u64>,
) -> Option<BackendCmd> {
    while let Some(conn) = connection.as_ref() {
        tokio::select! {
            biased;
            cmd = rx.recv() => return cmd,
            _ = conn.link_changed() => {
                if conn.alive() {
                    changes.send_modify(|_| {});
                } else {
                    let detail = if conn.closed_for_engine_change() {
                        "The paired computer changed its speech engine."
                    } else { "The paired computer disconnected." };
                    *connection = None;
                    disconnected(meta,detail.to_owned());
                    changes.send_modify(|revision| *revision += 1);
                }
            }
        }
    }
    rx.recv().await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_delays_are_bounded_and_trust_failures_stop_them() {
        let mut recovery = Recovery::default();
        for expected in [2, 5, 15, 30, 60, 60, 60] {
            let before = Instant::now();
            recovery.failed(true);
            let deadline = recovery.due.unwrap();
            let delay = Duration::from_secs(expected);
            assert!(deadline >= before + delay && deadline <= Instant::now() + delay);
        }
        assert!(!transient(&RemoteError::Unauthorized("denied".into())));
        assert!(!transient(&RemoteError::CertificateMismatch(
            "new host".into()
        )));
        assert!(transient(&RemoteError::Timeout("timed out".into())));
        recovery.failed(false);
        assert!(recovery.retry_after().is_none());
    }
}
