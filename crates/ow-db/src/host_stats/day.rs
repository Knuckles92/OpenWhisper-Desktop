//! The local Host dashboard counts only today's transcription requests.
//! Keep per-device timing out of the summary sent to paired computers.

use super::{DbResult, HostStatsRepository, HostStatsSummary, Names, Row, parse_utc, summarize};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

const QUARTER: i64 = 15 * 60;
const BAR_COUNT: i64 = 16;
const SPEED_POINTS: usize = 24;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ComputerDay {
    pub transcriptions: u64,
    pub audio_seconds: f64,
    pub last_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HostDay {
    pub day: NaiveDate,
    pub transcriptions: u64,
    pub failed: u64,
    pub audio_seconds: f64,
    pub host_seconds: f64,
    /// Oldest first, ending with the current quarter hour.
    pub bars: Vec<u64>,
    /// Most recent measured audio seconds per second of decoding.
    pub speeds: Vec<f64>,
    pub computers: BTreeMap<String, ComputerDay>,
}

pub(super) fn local_instant<Tz: TimeZone>(raw: &str, zone: &Tz) -> Option<DateTime<Tz>> {
    if let Ok(at) = DateTime::parse_from_rfc3339(raw.trim()) {
        return Some(at.with_timezone(zone));
    }
    // Python backfilled older wall-clock timestamps without an offset.
    zone.from_local_datetime(&parse_utc(raw)?.naive_utc())
        .earliest()
}

impl HostStatsRepository {
    /// Build both views of the same local snapshot in one database read.
    pub fn dashboard(
        &self,
        current_names: &HashMap<String, String>,
    ) -> DbResult<(HostStatsSummary, HostDay)> {
        let now = Local::now();
        let rows = self.rows(Names::Real, current_names, &Local)?;
        Ok((summarize(&rows, now.date_naive()), today(&rows, now)))
    }
}

fn today<Tz: TimeZone>(rows: &[Row], now: DateTime<Tz>) -> HostDay {
    let day = now.date_naive();
    let midnight = day.and_time(chrono::NaiveTime::MIN);
    let began = now
        .timezone()
        .from_local_datetime(&midnight)
        .earliest()
        .map_or_else(
            || now.timestamp() - (now.naive_local() - midnight).num_seconds(),
            |at| at.timestamp(),
        );
    let current = now.timestamp().div_euclid(QUARTER);
    let first = (current - BAR_COUNT + 1).max(began.div_euclid(QUARTER));
    let mut result = HostDay {
        day,
        transcriptions: 0,
        failed: 0,
        audio_seconds: 0.0,
        host_seconds: 0.0,
        bars: vec![0; (current - first + 1).max(0) as usize],
        speeds: vec![],
        computers: BTreeMap::new(),
    };
    let mut measured = Vec::new();
    for row in rows
        .iter()
        .filter(|r| r.day == day && r.kind == "transcribe")
    {
        if !row.ok {
            result.failed += 1;
            continue;
        }
        let Some(at) = row.local_timestamp else {
            continue;
        };
        result.transcriptions += 1;
        result.audio_seconds += row.audio;
        result.host_seconds += row.host;
        let bucket = at.timestamp().div_euclid(QUARTER);
        if (first..=current).contains(&bucket) {
            result.bars[(bucket - first) as usize] += 1;
        }
        if row.timed() {
            measured.push((at, row.audio / row.host));
        }
        if !row.device_id.is_empty() {
            let computer = result
                .computers
                .entry(row.device_id.clone())
                .or_insert(ComputerDay {
                    transcriptions: 0,
                    audio_seconds: 0.0,
                    last_at: at,
                });
            computer.transcriptions += 1;
            computer.audio_seconds += row.audio;
            computer.last_at = computer.last_at.max(at);
        }
    }
    measured.sort_by_key(|(at, _)| *at);
    let skip = measured.len().saturating_sub(SPEED_POINTS);
    result.speeds = measured
        .into_iter()
        .skip(skip)
        .map(|(_, speed)| speed)
        .collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, host_stats::NewHostStat};
    use chrono::{FixedOffset, Timelike};

    #[test]
    fn local_day_counts_only_successful_transcriptions_in_time_order() {
        let repo = HostStatsRepository::new(Database::in_memory().unwrap());
        let zone = FixedOffset::west_opt(8 * 3600).unwrap();
        let at = |day, hour, minute| {
            zone.with_ymd_and_hms(2026, 1, day, hour, minute, 0)
                .unwrap()
        };
        let save = |device: &str, stamp: DateTime<FixedOffset>, kind: &str, ok, audio, host| {
            repo.record(&NewHostStat {
                kind: kind.into(),
                device_id: device.into(),
                audio_seconds: audio,
                host_seconds: host,
                at: Some(stamp.with_timezone(&Utc)),
                success: ok,
                ..Default::default()
            })
            .unwrap();
        };
        save("a", at(5, 9, 40), "transcribe", true, 10., 0.5);
        save("b", at(5, 9, 10), "transcribe", true, 30., 1.);
        save("a", at(5, 9, 5), "transcribe", true, 10., 0.5);
        save("a", at(5, 9, 45), "transcribe", false, 100., 10.);
        save("a", at(4, 23, 30), "transcribe", true, 100., 10.);
        save("a", at(6, 0, 10), "transcribe", true, 100., 10.);
        save("a", at(5, 9, 50), "file_decode", true, 100., 10.);
        save("b", at(5, 9, 50), "text_cleanup", false, 0., 4.);
        let rows = repo.rows(Names::Real, &HashMap::new(), &zone).unwrap();
        let result = today(&rows, at(5, 10, 1));
        assert_eq!((result.transcriptions, result.failed), (3, 1));
        assert_eq!((result.audio_seconds, result.host_seconds), (50., 2.));
        assert_eq!(result.speeds, [20., 30., 20.]);
        assert_eq!(result.computers["a"].transcriptions, 2);
        assert_eq!(result.computers["a"].last_at, at(5, 9, 40));
        assert_eq!(result.computers["b"].audio_seconds, 30.);
        assert_eq!(result.bars.len(), 16);
        assert_eq!(&result.bars[11..], [2, 0, 1, 0, 0]);
        assert_eq!(today(&rows, at(5, 13, 16)).bars[0], 1);
        assert_eq!(today(&rows, at(5, 13, 31)).bars, [0; 16]);
        assert_eq!(today(&rows, at(6, 0, 20)).bars, [1, 0]);
        assert_eq!(today(&rows, at(7, 0, 0)).transcriptions, 0);
        let naive = local_instant("2026-01-05T09:05:00", &zone).unwrap();
        assert_eq!(naive.hour(), 9);
        assert_eq!(naive, at(5, 9, 5));
    }

    #[test]
    fn speed_line_keeps_latest_measured_requests_only() {
        let repo = HostStatsRepository::new(Database::in_memory().unwrap());
        let now = Utc.with_ymd_and_hms(2026, 2, 9, 3, 45, 0).unwrap();
        for i in 1..=30 {
            repo.record(&NewHostStat {
                kind: "transcribe".into(),
                audio_seconds: f64::from(i),
                host_seconds: if i > 28 { 0. } else { 1. },
                at: Some(now - chrono::Duration::seconds(i64::from(30 - i))),
                success: true,
                ..Default::default()
            })
            .unwrap();
        }
        let rows = repo.rows(Names::Real, &HashMap::new(), &Utc).unwrap();
        let result = today(&rows, now);
        assert_eq!(result.transcriptions, 30);
        assert_eq!(result.speeds, (5..=28).map(f64::from).collect::<Vec<_>>());
        assert!(result.computers.is_empty());
    }
}
