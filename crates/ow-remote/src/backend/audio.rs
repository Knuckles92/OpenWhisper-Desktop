//! Speech request admission and timing. Only an explicit "busy" response
//! guarantees the host did no work on the audio. Never retry a lost reply.
use super::{RemoteConnection, RemoteSpeechBackend};
use crate::RemoteError;
use crate::wire::{BACKEND_REQUEST_TIMEOUT_S, CODE_BUSY, encode_audio};
use ow_engine::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const BUSY_LIMIT: Duration = Duration::from_secs(90);
const MAX_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RemoteActivity {
    pub busy: bool,
    pub waiting_for_room: bool,
    pub replies: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTiming {
    pub host: String,
    pub requests: u64,
    pub round_trip_s: f64,
    pub host_s: Option<f64>,
    pub network_s: Option<f64>,
}

/// Cumulative counters allow a dictation to measure only its final pass.
/// The app watches activity separately from expensive model/settings updates.
#[derive(Clone, Copy, Default, Debug)]
pub struct AudioMark {
    active: usize,
    waiting: usize,
    replies: u64,
    round_trip_s: f64,
    host_s: f64,
    timed: u64,
}

impl AudioMark {
    #[must_use]
    pub fn activity(self) -> RemoteActivity {
        RemoteActivity {
            busy: self.active > 0,
            waiting_for_room: self.waiting > 0,
            replies: self.replies,
        }
    }

    fn since(self, before: Self, host: String) -> RemoteTiming {
        let requests = self.replies.saturating_sub(before.replies);
        let round_trip_s = (self.round_trip_s - before.round_trip_s).max(0.0);
        let host_s = (requests > 0 && self.timed.saturating_sub(before.timed) == requests)
            .then_some((self.host_s - before.host_s).max(0.0));
        RemoteTiming {
            host,
            requests,
            round_trip_s,
            host_s,
            network_s: host_s.map(|host| (round_trip_s - host).max(0.0)),
        }
    }
}

impl RemoteSpeechBackend {
    #[must_use]
    pub fn audio_updates(&self) -> watch::Receiver<AudioMark> {
        self.audio.clone()
    }

    #[must_use]
    pub fn timing_mark(&self) -> AudioMark {
        *self.audio.borrow()
    }

    #[must_use]
    pub fn timing_since(&self, before: AudioMark) -> RemoteTiming {
        let host = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .host_name
            .clone();
        self.timing_mark().since(before, host)
    }
}

// Preview and final jobs may overlap, and either future may be dropped.
struct InFlight<'a> {
    activity: &'a watch::Sender<AudioMark>,
    waiting: bool,
    success: Option<(Duration, Option<f64>)>,
}

impl InFlight<'_> {
    fn waiting(&mut self, waiting: bool) {
        if self.waiting != waiting {
            self.waiting = waiting;
            self.activity.send_modify(|stats| {
                if waiting {
                    stats.waiting += 1;
                } else {
                    stats.waiting -= 1;
                }
            });
        }
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.activity.send_modify(|stats| {
            stats.active -= 1;
            stats.waiting -= usize::from(self.waiting);
            if let Some((elapsed, host)) = self.success {
                stats.replies += 1;
                stats.round_trip_s += elapsed.as_secs_f64();
                if let Some(host) = host {
                    stats.timed += 1;
                    stats.host_s += host;
                }
            }
        });
    }
}

struct BusyRetry {
    started: Instant,
    delay: Duration,
}

impl BusyRetry {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            delay: Duration::from_secs(1),
        }
    }

    fn next(&mut self, elapsed: Duration, hint_ms: Option<u64>) -> Option<Duration> {
        if elapsed >= BUSY_LIMIT {
            return None;
        }
        let hint = Duration::from_millis(hint_ms.unwrap_or(0));
        let wait = self
            .delay
            .max(hint)
            .min(MAX_DELAY)
            .min(BUSY_LIMIT - elapsed);
        self.delay = self.delay.mul_f64(1.5).min(MAX_DELAY);
        Some(wait)
    }
}

/// Keep retries on the original socket and reuse the encoded samples. Each
/// attempt gets a fresh request ID, even for successive batches of one stream.
pub(super) async fn send(
    conn: &RemoteConnection,
    activity: &watch::Sender<AudioMark>,
    op: &str,
    fields: Value,
    pcm: &[f32],
    cancel: &CancellationToken,
) -> Result<Value, RemoteError> {
    if cancel.is_canceled() {
        return Err(RemoteError::Canceled);
    }
    let encoded = encode_audio(pcm);
    activity.send_modify(|s| s.active += 1);
    let mut flight = InFlight {
        activity,
        waiting: false,
        success: None,
    };
    let mut retry = None;
    let attempts = async {
        loop {
            if cancel.is_canceled() {
                return Err(RemoteError::Canceled);
            }
            flight.waiting(false);
            let started = Instant::now();
            let result = conn
                .request_timed(
                    op,
                    fields.clone(),
                    &encoded,
                    Some(Duration::from_secs(BACKEND_REQUEST_TIMEOUT_S)),
                )
                .await;
            match result {
                Ok((value, host_s)) => {
                    flight.success = Some((started.elapsed(), host_s));
                    return Ok(value);
                }
                Err(RemoteError::Request {
                    code: Some(code),
                    message,
                    retry_after_ms,
                }) if code == CODE_BUSY => {
                    let retry = retry.get_or_insert_with(BusyRetry::new);
                    let Some(wait) = retry.next(retry.started.elapsed(), retry_after_ms) else {
                        return Err(RemoteError::Busy {
                            message: format!(
                                "{message} It stayed busy for {} seconds.",
                                BUSY_LIMIT.as_secs()
                            ),
                            retry_after_ms: retry_after_ms.unwrap_or(0),
                        });
                    };
                    flight.waiting(true);
                    tokio::time::sleep(wait).await;
                }
                Err(err) => return Err(err),
            }
        }
    };
    // Dropping the wait removes this serial from the reader's pending map.
    tokio::select! {
        result = attempts => result,
        () = async {
            while !cancel.is_canceled() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        } => Err(RemoteError::Canceled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_obeys_the_host_hint_floor_cap_and_total_deadline() {
        let mut retry = BusyRetry::new();
        let mut elapsed = Duration::ZERO;
        for delay_ms in [1000, 1500, 2250, 3375, 5000, 5000] {
            let wait = retry.next(elapsed, Some(10)).unwrap();
            assert_eq!(wait, Duration::from_millis(delay_ms));
            elapsed += wait;
        }
        assert_eq!(
            BusyRetry::new().next(Duration::ZERO, Some(3200)),
            Some(Duration::from_millis(3200))
        );
        assert_eq!(
            BusyRetry::new().next(Duration::ZERO, Some(u64::MAX)),
            Some(MAX_DELAY)
        );
        assert_eq!(
            retry.next(Duration::from_millis(89_950), None),
            Some(Duration::from_millis(50))
        );
        assert_eq!(retry.next(BUSY_LIMIT, None), None);
    }

    #[test]
    fn never_estimate_missing_host_time_or_report_negative_network_time() {
        let mark = AudioMark::default();
        let one = AudioMark {
            replies: 1,
            timed: 1,
            host_s: 0.2,
            round_trip_s: 0.19999,
            ..mark
        };
        let two = AudioMark {
            replies: 2,
            round_trip_s: 0.3,
            ..one
        };
        assert_eq!(one.since(mark, String::new()).network_s, Some(0.0));
        assert_eq!(two.since(mark, String::new()).network_s, None);
        assert_eq!(two.since(two, String::new()).host_s, None);
    }
}
