//! Calendar and export cover the whole library, independently of the sidebar's
//! current search and page. Load on demand and index local days off the UI thread.
use crate::state::AppState;
use crate::widgets::local_day;
use chrono::NaiveDate;
use ow_app::controller::{AppController, UiHistoryEntry, UiHistoryQuery, UiMeetingSummary};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Archive {
    pub entries: Vec<UiHistoryEntry>,
    pub days: Vec<Option<NaiveDate>>,
    pub meetings: Vec<UiMeetingSummary>,
    pub meeting_days: Vec<Option<NaiveDate>>,
    /// The 1st, 10th, 50th and other round recordings ever made, by their id.
    pub milestones: HashMap<String, usize>,
}

fn pages<T>(
    mut read: impl FnMut(usize, usize) -> Result<Vec<T>, String>,
) -> Result<Vec<T>, String> {
    const PAGE: usize = 250;
    let mut items = Vec::new();
    loop {
        let batch = read(PAGE, items.len())?;
        let done = batch.len() < PAGE;
        items.extend(batch);
        if done {
            return Ok(items);
        }
    }
}

impl Archive {
    fn new(entries: Vec<UiHistoryEntry>, meetings: Vec<UiMeetingSummary>) -> Self {
        let mut all: Vec<_> = entries
            .iter()
            .map(|e| (&e.created_at, &e.id))
            .chain(meetings.iter().map(|m| (&m.started_at, &m.id)))
            .collect();
        all.sort();
        let milestones = all
            .iter()
            .zip(1..)
            .filter(|(_, n)| matches!(n, 1 | 10 | 50 | 100 | 250 | 500) || n % 1000 == 0)
            .map(|((_, id), n)| ((*id).clone(), n))
            .collect();
        Self {
            milestones,
            days: entries.iter().map(|e| local_day(&e.created_at)).collect(),
            meeting_days: meetings.iter().map(|m| local_day(&m.started_at)).collect(),
            entries,
            meetings,
        }
    }

    fn load(ctrl: &AppController, include_meetings: bool) -> Result<Self, String> {
        let entries = pages(|limit, offset| {
            ctrl.query_history(UiHistoryQuery {
                limit: Some(limit),
                offset: Some(offset),
                ..Default::default()
            })
            .map_err(|e| e.to_string())
        })?;
        let meetings = if include_meetings {
            pages(|limit, offset| {
                ctrl.meeting_cards_page(false, limit, offset)
                    .map_err(|e| e.to_string())
            })?
        } else {
            Vec::new()
        };
        Ok(Self::new(entries, meetings))
    }
}

impl AppState {
    pub(crate) fn needs_archive(&self) -> bool {
        self.history_calendar.is_some()
            || self.history_export.is_some()
            || self.history_day_filter.is_some()
    }

    pub(crate) fn load_archive(&mut self) {
        if !self.needs_archive() {
            return;
        }
        self.archive_generation += 1;
        let generation = self.archive_generation;
        let Some(b) = &self.backend else {
            self.archive = Some(Ok(Archive::new(
                self.history.clone(),
                self.meetings.clone(),
            )));
            return;
        };
        let include_meetings = self.history_calendar.is_some();
        self.archive = None;
        b.run_blocking(
            move |ctrl| Archive::load(&ctrl, include_meetings),
            move |s, tx, result| {
                if generation == s.archive_generation && s.needs_archive() {
                    if let Err(err) = &result {
                        s.toast(
                            format!("Couldn't load history. {err}"),
                            crate::state::ToastTone::Danger,
                            tx,
                        );
                    }
                    s.archive = Some(result);
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_beyond_sidebar_and_never_exports_a_partial_result() {
        for n in [0, 200, 251, 500, 1001] {
            let rows =
                pages(|limit, offset| Ok((offset..n.min(offset + limit)).collect())).unwrap();
            assert_eq!(rows, (0..n).collect::<Vec<_>>());
        }
        assert_eq!(
            pages(|limit, offset| if offset == 0 {
                Ok(vec![1; limit])
            } else {
                Err("read error".into())
            }),
            Err("read error".into())
        );
    }
}
