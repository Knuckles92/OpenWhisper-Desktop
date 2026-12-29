//! One background timer per running desktop, including while its window is hidden.

use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use ow_core::UpdatesBackupSettings;
use serde_json::Value;

use super::FeedConfig;

const START_DELAY: Duration = Duration::from_secs(8);
const SUCCESS_INTERVAL: Duration = Duration::from_secs(4 * 3600);
const RETRY_INTERVAL: Duration = Duration::from_secs(3600);

/// A new track needs a fresh offer. Failed checks and rate limits span tracks.
pub fn set_beta_track(settings: &mut UpdatesBackupSettings, beta: bool) {
    if settings.update_beta_track_enabled != beta {
        settings.update_beta_track_enabled = beta;
        settings.update_last_check_at = None;
    }
}

/// A late result for a track the user has left cannot postpone its replacement.
pub fn record_check(
    settings: &mut UpdatesBackupSettings,
    beta: bool,
    succeeded: bool,
    at: DateTime<Utc>,
) {
    let stamp = Some(Value::String(at.to_rfc3339()));
    if !succeeded {
        settings.update_last_failed_check_at = stamp;
    } else if settings.update_beta_track_enabled == beta {
        settings.update_last_check_at = stamp;
    }
}

/// Ignore malformed values and times in the future after a clock adjustment.
fn elapsed(value: &Option<Value>, now: DateTime<Utc>) -> Option<Duration> {
    let raw = value.as_ref()?.as_str()?.trim();
    let at = DateTime::parse_from_rfc3339(raw)
        .map(|at| at.to_utc())
        .or_else(|_| {
            NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f")
                .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f"))
                .map(|at| at.and_utc())
        })
        .ok()?;
    (now - at).to_std().ok()
}

fn wait_for_check(
    settings: &UpdatesBackupSettings,
    now: DateTime<Utc>,
    launch: bool,
) -> Option<Duration> {
    if !settings.update_check_enabled {
        return None;
    }
    let success = elapsed(&settings.update_last_check_at, now)
        .filter(|_| !launch)
        .map_or(Duration::ZERO, |age| SUCCESS_INTERVAL.saturating_sub(age));
    let failure = elapsed(&settings.update_last_failed_check_at, now)
        .map_or(Duration::ZERO, |age| RETRY_INTERVAL.saturating_sub(age));
    Some(success.max(failure))
}

enum Wake {
    Preferences,
    ManualCheck,
    Stop,
}

#[derive(Default)]
pub struct UpdateSchedule {
    sender: OnceLock<mpsc::Sender<Wake>>,
}

impl UpdateSchedule {
    /// The caller supplies the current profile and a blocking feed check. A build
    /// with no configured source has no worker, timer, or network activity.
    pub fn start(
        &self,
        feed: &FeedConfig,
        read: impl Fn() -> UpdatesBackupSettings + Send + 'static,
        check: impl Fn() + Send + 'static,
    ) -> std::io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        if !feed.has_source() || self.sender.set(sender).is_err() {
            return Ok(());
        }
        std::thread::Builder::new()
            .name("ow-update-check".into())
            .spawn(move || {
                let mut launch = true;
                let mut delay = Some(START_DELAY);
                loop {
                    let wake = match delay {
                        Some(wait) => receiver.recv_timeout(wait),
                        None => receiver
                            .recv()
                            .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                    };
                    match wake {
                        Ok(Wake::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(Wake::Preferences) => {
                            delay = Some(START_DELAY);
                            continue;
                        }
                        Ok(Wake::ManualCheck) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            delay = wait_for_check(&read(), Utc::now(), launch);
                            if delay != Some(Duration::ZERO) {
                                continue;
                            }
                            check();
                        }
                    }
                    // Even if the profile could not be saved, never spin on a failed check.
                    launch = false;
                    delay = wait_for_check(&read(), Utc::now(), false)
                        .map(|wait| wait.max(RETRY_INTERVAL));
                }
            })?;
        Ok(())
    }

    fn wake(&self, wake: Wake) {
        if let Some(sender) = self.sender.get() {
            let _ = sender.send(wake);
        }
    }

    pub fn preferences_changed(&self) {
        self.wake(Wake::Preferences);
    }

    pub fn manual_check_finished(&self) {
        self.wake(Wake::ManualCheck);
    }

    pub fn stop(&self) {
        self.wake(Wake::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::UpdateSource;
    use serde_json::json;

    #[test]
    fn launch_skips_success_but_observes_failure_even_after_restart() {
        let now = "2026-01-02T10:00:00Z".parse().unwrap();
        let settings = UpdatesBackupSettings {
            update_last_check_at: Some(json!("2026-01-02T10:45:00+01:00")),
            update_last_failed_check_at: Some(json!("2026-01-02T09:30:00.000000")),
            ..Default::default()
        };
        let saved = serde_json::to_string(&settings).unwrap();
        let restored = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            wait_for_check(&restored, now, true),
            Some(Duration::from_secs(1800))
        );
        assert_eq!(
            wait_for_check(&restored, now, false),
            Some(Duration::from_secs(13500))
        );
        let due = now + chrono::Duration::minutes(30);
        assert_eq!(wait_for_check(&restored, due, true), Some(Duration::ZERO));
        assert_eq!(
            wait_for_check(&restored, now + SUCCESS_INTERVAL, false),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn switching_tracks_only_resets_the_success_interval() {
        let now = Utc::now();
        let mut settings = UpdatesBackupSettings {
            update_api_retry_at: Some(json!("later")),
            ..Default::default()
        };
        record_check(&mut settings, false, true, now);
        record_check(&mut settings, false, false, now);
        set_beta_track(&mut settings, false);
        assert_eq!(
            wait_for_check(&settings, now, false),
            Some(SUCCESS_INTERVAL)
        );
        set_beta_track(&mut settings, true);
        record_check(&mut settings, false, true, now);
        assert_eq!(wait_for_check(&settings, now, false), Some(RETRY_INTERVAL));
        assert_eq!(settings.update_api_retry_at, Some(json!("later")));
    }

    #[test]
    fn disabled_missing_source_bad_values_and_clock_rollback() {
        let settings = UpdatesBackupSettings {
            update_last_check_at: Some(json!("2030-01-01T00:00:00Z")),
            update_last_failed_check_at: Some(json!("invalid")),
            ..Default::default()
        };
        let now = "2026-01-02T10:00:00Z".parse().unwrap();
        assert_eq!(wait_for_check(&settings, now, false), Some(Duration::ZERO));
        let off = UpdatesBackupSettings {
            update_check_enabled: false,
            ..settings
        };
        assert_eq!(wait_for_check(&off, now, true), None);
        let timer = UpdateSchedule::default();
        let feed = FeedConfig::resolve(UpdateSource::None, None);
        timer.start(&feed, || panic!(), || panic!()).unwrap();
        assert!(timer.sender.get().is_none());
    }
}
