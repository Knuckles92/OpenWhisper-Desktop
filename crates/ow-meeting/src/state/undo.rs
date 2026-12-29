//! Undo history that shares unchanged items between edits.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::{CardItem, CustomReportRecord, HighlightPulse, MeetingState, StoredSegment};

const MAX_UNDO: usize = 100;

/// The meeting before each recent edit, by the edit's sequence number.
#[derive(Default)]
pub(super) struct UndoStack(BTreeMap<u64, UndoPoint>);

struct UndoPoint {
    /// Everything except the lists below, which are most of a long meeting.
    rest: MeetingState,
    cards: BTreeMap<String, Vec<Arc<CardItem>>>,
    highlights: Vec<Arc<HighlightPulse>>,
    reports: Vec<Arc<CustomReportRecord>>,
    /// Only the transcript lines this edit changed. Undo must not remove later speech.
    segments: Vec<StoredSegment>,
}

impl UndoStack {
    pub(super) fn push(&mut self, seq: u64, mut state: MeetingState, segments: Vec<StoredSegment>) {
        let last = self.0.last_key_value().map(|(_, point)| point);
        let cards = std::mem::take(&mut state.cards)
            .into_iter()
            .map(|(card, items)| {
                let known = last.and_then(|point| point.cards.get(&card));
                let items = share(items, known, |item| &item.id);
                (card, items)
            })
            .collect();
        let highlights = share(
            std::mem::take(&mut state.highlights),
            last.map(|point| &point.highlights),
            |pulse| &pulse.id,
        );
        let reports = share(
            std::mem::take(&mut state.custom_reports),
            last.map(|point| &point.reports),
            |report| &report.id,
        );
        let point = UndoPoint {
            rest: state,
            cards,
            highlights,
            reports,
            segments,
        };
        self.0.insert(seq, point);
        while self.0.len() > MAX_UNDO {
            self.0.pop_first();
        }
    }

    /// The whole meeting before edit `seq`, and the transcript lines it changed.
    pub(super) fn before(&self, seq: u64) -> Option<(MeetingState, Vec<StoredSegment>)> {
        let point = self.0.get(&seq)?;
        let mut state = point.rest.clone();
        state.cards = point
            .cards
            .iter()
            .map(|(card, items)| (card.clone(), copy(items)))
            .collect();
        state.highlights = copy(&point.highlights);
        state.custom_reports = copy(&point.reports);
        Some((state, point.segments.clone()))
    }

    pub(super) fn remove(&mut self, seq: u64) {
        self.0.remove(&seq);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

fn share<T: PartialEq>(
    rows: Vec<T>,
    known: Option<&Vec<Arc<T>>>,
    id: impl Fn(&T) -> &str,
) -> Vec<Arc<T>> {
    let known: HashMap<&str, &Arc<T>> = known
        .into_iter()
        .flatten()
        .map(|row| (id(row), row))
        .collect();
    // Collecting directly would keep the much larger allocation of `rows`.
    let mut shared = Vec::with_capacity(rows.len());
    shared.extend(rows.into_iter().map(|row| match known.get(id(&row)) {
        Some(same) if ***same == row => Arc::clone(same),
        _ => Arc::new(row),
    }));
    shared
}

fn copy<T: Clone>(rows: &[Arc<T>]) -> Vec<T> {
    rows.iter().map(|row| T::clone(row)).collect()
}
