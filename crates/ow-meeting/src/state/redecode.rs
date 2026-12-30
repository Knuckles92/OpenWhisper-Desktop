//! Reconcile a clean transcript with the draft, including human pins and
//! references to speech. This is shared by End, retry and crash recovery.
use super::*;
use ow_db::meeting_sync::{SegmentInterval, TranscriptAlignment, align_transcript};
use std::collections::HashMap;

pub(crate) fn align(old: &[StoredSegment], fresh: &[StoredSegment]) -> TranscriptAlignment {
    fn intervals(lines: &[StoredSegment]) -> Vec<SegmentInterval<'_>> {
        lines
            .iter()
            .map(|s| SegmentInterval {
                channel: &s.channel,
                start_s: s.start_s,
                end_s: s.end_s,
            })
            .collect()
    }
    align_transcript(&intervals(old), &intervals(fresh))
}

fn remap_evidence(state: &mut MeetingState, ids: &HashMap<&str, String>, now: &str) {
    let target = |id: &str| ids.get(id).filter(|_| id.starts_with("sg_")).cloned();
    let remap = |evidence: &mut Vec<String>| {
        let mut seen = HashSet::new();
        *evidence = evidence
            .iter()
            .filter_map(|id| target(id))
            .filter(|id| seen.insert(id.clone()))
            .collect();
    };
    for &key in CARD_KEYS {
        let Some(items) = state.cards.get_mut(key) else {
            continue;
        };
        for item in items {
            remap(&mut item.evidence);
            // Preserve human work and live notes for final consolidation.
            if !matches!(key, "user_notes" | "live_notes")
                && item.status == super::ItemStatus::Proposed
                && !item.is_protected()
                && item.evidence.is_empty()
            {
                item.status = super::ItemStatus::Removed;
                item.revision += 1;
                item.updated_at = now.into();
            }
        }
    }
    for q in &mut state.questions {
        remap(&mut q.evidence);
    }
    for review in &mut state.review.items {
        remap(&mut review.evidence);
    }
    for rule in &mut state.term_corrections {
        remap(&mut rule.evidence);
    }
    remap(&mut state.rolling_summary_evidence);
    state.highlights.retain_mut(|pulse| {
        let Some(id) = target(&pulse.segment_id) else {
            return false;
        };
        pulse.segment_id = id;
        true
    });
    state.citation_checks.clear();
}

fn reconcile(
    state: &mut MeetingState,
    old: &[StoredSegment],
    fresh: &mut Vec<StoredSegment>,
    now: &str,
) -> MeetingResult<()> {
    let mut seen = HashSet::with_capacity(fresh.len());
    for line in fresh.iter_mut() {
        if line.id.trim().is_empty() {
            line.id = new_prefixed_id("sg");
        }
        if !seen.insert(line.id.clone()) {
            return Err(MeetingError::Validation(
                "Duplicate transcript segment.".into(),
            ));
        }
    }
    let mapping = align(old, fresh);
    let mut ids = HashMap::with_capacity(old.len());
    for (oi, ni) in mapping.pairs {
        let prior = &old[oi];
        let line = &mut fresh[ni];
        ids.insert(prior.id.as_str(), line.id.clone());
        if prior.speaker_pinned
            || (prior
                .speaker_participant_id
                .as_deref()
                .is_some_and(|p| !p.is_empty())
                && line
                    .speaker_participant_id
                    .as_deref()
                    .is_none_or(str::is_empty))
        {
            line.speaker_participant_id
                .clone_from(&prior.speaker_participant_id);
            line.speaker_label.clone_from(&prior.speaker_label);
            line.speaker_source.clone_from(&prior.speaker_source);
            line.speaker_pinned = prior.speaker_pinned;
        }
    }

    for (line, fallback) in old.iter().zip(mapping.unique_new_for_old) {
        if ids.contains_key(line.id.as_str()) {
            continue;
        }
        if line.speaker_pinned {
            if !seen.insert(line.id.clone()) {
                return Err(MeetingError::Validation(
                    "A new segment conflicts with a manually labeled line.".into(),
                ));
            }
            fresh.push(line.clone());
            ids.insert(&line.id, line.id.clone());
        } else if let Some(ni) = fallback {
            ids.insert(&line.id, fresh[ni].id.clone());
        }
    }
    remap_evidence(state, &ids, now);

    // Register inferred participants in the same commit as their first
    // lines. A failed decode must not leave extra people in the meeting.
    fresh.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    for (i, line) in fresh.iter_mut().enumerate() {
        line.seq = (i + 1) as i64;
        if line.speaker_pinned || line.speaker_source != "diarizer" {
            continue;
        }
        let Some(pid) = &line.speaker_participant_id else {
            continue;
        };
        if let Some(person) = state.participants.iter().find(|p| &p.id == pid) {
            line.speaker_label = Some(person.display_name.clone());
        } else if let Some(n) = pid
            .strip_prefix("spk_")
            .and_then(|s| s.parse::<usize>().ok())
        {
            let name = format!("Speaker {n}");
            state.participants.push(Participant {
                id: pid.clone(),
                display_name: name.clone(),
                kind: super::ParticipantKind::OthersCluster,
                is_provisional: true,
                suggested_name: None,
            });
            line.speaker_label = Some(name);
        }
    }
    Ok(())
}

impl MeetingStateStore {
    /// Commit all transcript rows and their references before publishing
    /// the replacement. A failed transaction leaves both snapshots intact.
    pub fn replace_segments(
        &self,
        mut fresh: Vec<StoredSegment>,
    ) -> MeetingResult<Vec<StoredSegment>> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = guard.state.clone();
        let now = Utc::now().to_rfc3339();
        reconcile(&mut state, &guard.segments, &mut fresh, &now)?;
        state.seq += 1;
        if self.repo.is_some() {
            let id = &state.meeting_id;
            let dirty_cards = diff_cards(&guard.state.cards, &state.cards);
            let dirty_speakers = diff_participants(&guard.state.participants, &state.participants);
            let notes = (!dirty_cards.is_empty()).then(|| render_notes_for_fts(&state));
            let meta = (
                id.clone(),
                None,
                state.status.clone(),
                state.ended_at.clone(),
                None,
                notes,
                Some(serde_json::to_string(&state)?),
            );
            let change = TranscriptChange::Replace {
                previous: segment_inputs(id, &guard.segments),
                fresh: segment_inputs(id, &fresh),
            };
            if !self.write_through_prepared(meta, &dirty_speakers, &dirty_cards, change) {
                return Err(MeetingError::InvalidState(
                    "The transcript could not be replaced. The previous version was kept.".into(),
                ));
            }
        }
        guard.state = state;
        guard.cards_json_cache = None;
        guard.card_item_json_cache.clear();
        // Snapshots captured against the draft may point at deleted lines.
        guard.undo_stack.clear();
        let mut removed_count = 0;
        if self.transcript_tx.receiver_count() > 0 || self.events.is_some() {
            let final_ids: HashSet<_> = fresh.iter().map(|s| s.id.as_str()).collect();
            let removed_ids: Vec<_> = guard
                .segments
                .iter()
                .filter(|s| !final_ids.contains(s.id.as_str()))
                .map(|s| s.id.clone())
                .collect();
            removed_count = removed_ids.len();
            if self.transcript_tx.receiver_count() > 0 {
                let _ = self.transcript_tx.send(Arc::new(TranscriptBatch {
                    kind: "segments",
                    items: guard.state.project(fresh.clone()),
                    removed_ids: Some(removed_ids),
                }));
            }
        }
        guard.segments = fresh;
        let fresh = guard.state.project(guard.segments.clone());
        if self.patch_tx.receiver_count() > 0 {
            let _ = self.patch_tx.send(StatePatchEvent {
                seq: guard.state.seq,
                actor_type: ActorType::System,
                actor_id: Some("finalization".into()),
                ops: vec![],
                results: vec![],
                state: guard.state.clone(),
                timestamp: now,
            });
        }
        let id = guard.state.meeting_id.clone();
        let status = guard.state.status.clone();
        drop(guard);
        if let Some(committed) = &self.committed {
            committed(&id, &status, &fresh);
        }
        if let Some(events) = &self.events {
            events(ow_core::AppEvent::MeetingRedecoded {
                meeting_id: id,
                segment_count: fresh.len() as u64,
                removed_count: removed_count as u64,
            });
        }
        Ok(fresh)
    }
}
