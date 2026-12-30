//! The last live dictation belongs to this computer. A host-only move can
//! remove its row before the user asks for the original.
use crate::{DbResult, HistoryEntry, HistoryRepository};
use std::sync::Mutex;

#[derive(Clone)]
pub struct LastDictation {
    pub id: String,
    pub raw: String,
    pub edited: bool,
    pub on_host: bool,
}

impl LastDictation {
    fn from_entry(entry: &HistoryEntry) -> Option<Self> {
        if entry.source != "dictation"
            || entry.model.as_deref() == Some("scratchpad")
            || !entry.is_local()
        {
            return None;
        }
        Some(Self {
            id: entry.id.clone(),
            raw: entry.raw_text.clone(),
            edited: entry.version().is_some(),
            on_host: false,
        })
    }
}

#[derive(Default)]
pub struct RecentDictation(Mutex<Option<LastDictation>>);

impl RecentDictation {
    pub fn clear(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn saved(&self, entry: &HistoryEntry) {
        if let Some(snapshot) = LastDictation::from_entry(entry) {
            *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(snapshot);
        }
    }

    pub fn forget(&self, id: &str) {
        let mut slot = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(|d| d.id == id) {
            *slot = None;
        }
    }

    pub fn latest(
        &self,
        repo: &HistoryRepository,
        moves_to_host: bool,
    ) -> DbResult<Option<LastDictation>> {
        let snapshot = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(mut recent) = snapshot {
            if let Some(entry) = repo.get(&recent.id)? {
                return Ok(LastDictation::from_entry(&entry));
            }
            if moves_to_host {
                recent.on_host = true;
                return Ok(Some(recent));
            }
        }
        // Do not reach past newer dictations kept elsewhere after a restart.
        if moves_to_host {
            return Ok(None);
        }
        Ok(repo
            .latest_live_take()?
            .as_ref()
            .and_then(LastDictation::from_entry))
    }
}
