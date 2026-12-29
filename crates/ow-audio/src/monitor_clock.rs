//! PulseAudio and PipeWire can return a second of captured audio in a burst.
//! Stamping each read at delivery would make consecutive blocks overlap.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct MonitorClock {
    origin: Option<Instant>,
    frames: u64,
    window_start: Option<Instant>,
    min_lag: Option<Duration>,
}

impl MonitorClock {
    pub(crate) fn stamp(&mut self, frames: usize, rate: u32, now: Instant) -> Instant {
        let start = self.frames;
        self.frames += frames as u64;
        let elapsed = |n: u64| Duration::from_secs_f64(n as f64 / f64::from(rate.max(1)));
        // A block cannot have arrived before its final sample was recorded.
        // The least delayed delivery gives the tightest estimate of the origin.
        let bound = now.checked_sub(elapsed(self.frames)).unwrap_or(now);
        let origin = self.origin.get_or_insert(bound);
        *origin = (*origin).min(bound);
        let lag = now.saturating_duration_since(*origin + elapsed(self.frames));
        let window = self.window_start.get_or_insert(now);
        if lag >= Duration::from_millis(2500) {
            *origin = bound;
            *window = now;
            self.min_lag = None;
        } else {
            let minimum = self.min_lag.get_or_insert(lag);
            *minimum = (*minimum).min(lag);
            if now.saturating_duration_since(*window) >= Duration::from_secs(2) {
                // Only account for lost frames if every block was late.
                if *minimum > Duration::from_millis(150) {
                    *origin += *minimum;
                }
                *window = now;
                self.min_lag = None;
            }
        }
        *origin + elapsed(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same block size and burst schedule as Python test_meeting_linux_capture.
    fn exercise(
        period: f64,
        seconds: f64,
        lost: std::ops::Range<f64>,
        stalled: std::ops::Range<f64>,
    ) -> Vec<(f64, f64)> {
        let origin = Instant::now();
        let mut clock = MonitorClock::default();
        let mut stamps = Vec::new();
        for index in 0..(seconds * 48000. / 1024.) as i32 {
            let start = f64::from(index * 1024) / 48000.;
            if lost.contains(&start) {
                continue;
            }
            let end = start + 1024. / 48000.;
            let mut release = (end / period).ceil() * period;
            if stalled.contains(&end) {
                release = release.max(stalled.end);
            }
            let now = origin + Duration::from_secs_f64(release + 0.005);
            let stamp = clock.stamp(1024, 48000, now);
            stamps.push((start, stamp.duration_since(origin).as_secs_f64()));
        }
        stamps
    }

    #[test]
    fn burst_and_temporary_backlog_do_not_skip_captured_frames() {
        for timed in [
            exercise(1.0, 8., 0.0..0.0, 0.0..0.0),
            exercise(0.1, 8., 0.0..0.0, 3.0..4.0),
        ] {
            for &(expected, actual) in &timed[46..] {
                assert!((expected - actual).abs() < 0.03);
            }
            for pair in timed[46..].windows(2) {
                assert!((pair[1].1 - pair[0].1 - 1024. / 48000.).abs() < 0.005);
            }
        }
    }

    #[test]
    fn persistent_loss_resyncs_and_a_long_dropout_advances_immediately() {
        let short = exercise(0.1, 10., 3.0..4.0, 0.0..0.0);
        for &(expected, actual) in short.iter().filter(|(start, _)| *start >= 8.2) {
            assert!((expected - actual).abs() < 0.03, "{expected} {actual}");
        }
        let long = exercise(0.1, 9., 3.0..6.0, 0.0..0.0);
        for &(expected, actual) in long.iter().filter(|(start, _)| *start >= 6.).take(5) {
            assert!((expected - actual).abs() < 0.12, "{expected} {actual}");
        }
    }

    #[test]
    fn one_second_deliveries_match_python_during_extended_stalls_and_dropouts() {
        let timed = exercise(1., 12.8, 0.0..0.0, 3.0..4.8);
        let max_step_error = timed[46..]
            .windows(2)
            .map(|pair| (pair[1].1 - pair[0].1 - 1024. / 48000.).abs())
            .fold(0_f64, f64::max);
        assert!((max_step_error - 0.005333333333328).abs() < 1e-8);
        let timed = exercise(1., 12.8, 3.0..7.0, 0.0..0.0);
        let (_, first) = timed.into_iter().find(|(start, _)| *start >= 7.).unwrap();
        assert!((first - 7.98366666666666).abs() < 1e-8);
    }
}
