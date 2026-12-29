//! Bounded, pin-aware voice grouping, matching meeting/diarize/clustering.py.
use super::{
    DiarizerInner, MERGE_DISTANCE, PIN_WEIGHT, RelabelOp, SpeakerCluster, TrackedSegment,
    average_linkage_owned, cosine_similarity, l2_normalize,
};
use std::collections::{BTreeMap, HashMap};

const RECENT: usize = 400;
const MAX_WORKING_SET: usize = 600;
const MIN_SPLIT_SEGMENTS: usize = 3;

struct Voice<'a> {
    index: Option<usize>,
    owner: &'a str,
    vector: std::borrow::Cow<'a, [f32]>,
    weight: usize,
}

#[derive(Default)]
struct Mean {
    sum: Vec<f32>,
    count: usize,
}

impl Mean {
    fn push(&mut self, vector: &[f32]) {
        if self.sum.is_empty() {
            self.sum.resize(vector.len(), 0.);
        }
        for (s, &v) in self.sum.iter_mut().zip(vector) {
            *s += v;
        }
        self.count += 1;
    }
}

// Retain the recent turns and pins. A read-only centroid for each older
// speaker carries less weight than a single manual correction.
fn working_set(lines: &[TrackedSegment]) -> Vec<Voice<'_>> {
    let mut pinned = Vec::new();
    let mut recent = Vec::new();
    let mut history = BTreeMap::<&str, Mean>::new();
    let pin_count = lines
        .iter()
        .filter(|s| s.pinned && s.embedding.is_some())
        .count();
    let budget = RECENT.min(MAX_WORKING_SET.saturating_sub(pin_count));
    for (index, line) in lines.iter().enumerate().rev() {
        let Some(vector) = line.embedding.as_deref() else {
            continue;
        };
        let target = if line.pinned && pinned.len() < MAX_WORKING_SET {
            &mut pinned
        } else if !line.pinned && recent.len() < budget {
            &mut recent
        } else {
            history
                .entry(&line.participant_id)
                .or_default()
                .push(vector);
            continue;
        };
        target.push(Voice {
            index: Some(index),
            owner: &line.participant_id,
            vector: vector.into(),
            weight: if line.pinned { PIN_WEIGHT } else { 1 },
        });
    }
    pinned.reverse();
    pinned.extend(recent.into_iter().rev());
    for (owner, mean) in history {
        if mean.sum.iter().all(|v| v.abs() < 1e-8) {
            continue;
        }
        pinned.push(Voice {
            index: None,
            owner,
            vector: l2_normalize(&mean.sum).into(),
            weight: mean.count.min(PIN_WEIGHT - 1),
        });
    }
    pinned
}

struct Claim {
    speaker: String,
    weight: usize,
    members: Vec<usize>,
}

fn groups(lines: &[TrackedSegment]) -> Vec<Claim> {
    let voices = working_set(lines);
    let mut distances = vec![vec![0.; voices.len()]; voices.len()];
    for (i, a) in voices.iter().enumerate() {
        for (j, b) in voices.iter().enumerate().skip(i + 1) {
            let d = (1. - cosine_similarity(&a.vector, &b.vector)).clamp(0., 2.);
            distances[i][j] = d;
            distances[j][i] = d;
        }
    }
    let mut claims = Vec::new();
    for group in average_linkage_owned(distances, MERGE_DISTANCE) {
        let mut votes = HashMap::<&str, usize>::new();
        let mut members = Vec::new();
        for idx in group {
            let v = &voices[idx];
            *votes.entry(v.owner).or_default() += v.weight;
            if let Some(i) = v.index {
                members.push(i);
            }
        }
        if let Some((speaker, weight)) = votes.into_iter().max_by_key(|&(id, w)| (w, id)) {
            claims.push(Claim {
                speaker: speaker.to_string(),
                weight,
                members,
            });
        }
    }
    // Two distinct clusters may claim the same earlier speaker. The weaker
    // group gets a new participant only after three supporting turns.
    claims.sort_by(|a, b| {
        a.speaker
            .cmp(&b.speaker)
            .then(b.weight.cmp(&a.weight))
            .then(b.members.len().cmp(&a.members.len()))
            .then_with(|| {
                a.members
                    .first()
                    .map(|&i| &lines[i].id)
                    .cmp(&b.members.first().map(|&i| &lines[i].id))
            })
    });
    claims
}

pub(super) fn run_agglomerative_recluster(inner: &mut DiarizerInner) -> Vec<RelabelOp> {
    let mut relabels = Vec::new();
    let mut last = None;
    for claim in groups(&inner.segments) {
        let mut speaker = claim.speaker.clone();
        if last.as_ref() == Some(&speaker) && claim.members.len() >= MIN_SPLIT_SEGMENTS {
            speaker = format!("spk_{}", inner.next_speaker_num);
            inner.next_speaker_num += 1;
        }
        last = Some(claim.speaker);
        for i in claim.members {
            let line = &mut inner.segments[i];
            if !line.pinned && line.participant_id != speaker {
                line.participant_id.clone_from(&speaker);
                relabels.push(RelabelOp {
                    segment_id: line.id.clone(),
                    participant_id: speaker.clone(),
                });
            }
        }
    }
    rebuild_clusters(inner);
    relabels
}

pub(super) fn rebuild_clusters(inner: &mut DiarizerInner) {
    let mut labels = Vec::<&str>::new();
    let mut means = HashMap::<&str, (Mean, bool)>::new();
    for line in &inner.segments {
        let Some(vector) = &line.embedding else {
            continue;
        };
        let (mean, pinned) = means.entry(&line.participant_id).or_insert_with(|| {
            labels.push(&line.participant_id);
            (Mean::default(), false)
        });
        mean.push(vector);
        *pinned |= line.pinned;
    }
    inner.clusters = labels
        .into_iter()
        .map(|id| {
            let (mean, pinned) = &means[id];
            SpeakerCluster {
                participant_id: id.to_string(),
                display_name: id
                    .strip_prefix("spk_")
                    .map(|n| format!("Speaker {n}"))
                    .unwrap_or_else(|| "Others".into()),
                centroid: l2_normalize(&mean.sum),
                count: mean.count,
                pinned: *pinned,
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn segment(i: usize) -> TrackedSegment {
        TrackedSegment {
            id: format!("line{i}"),
            start_s: i as f64,
            end_s: i as f64 + 1.,
            participant_id: "spk_1".into(),
            embedding: Some(vec![1., 0.]),
            pinned: false,
        }
    }

    #[test]
    fn two_hours_of_history_do_not_create_a_two_hour_distance_matrix() {
        let mut lines: Vec<_> = (0..7200).map(segment).collect();
        lines[0].pinned = true;
        let set = working_set(&lines);
        assert_eq!(set.len(), 402);
        assert_eq!(set[0].index, Some(0));
        assert_eq!(set[1].index, Some(6800));
        assert_eq!(set.last().unwrap().index, None);
        assert_eq!(set.last().unwrap().weight, 99);
        assert_eq!(set[0].weight, 100);
    }

    #[test]
    fn distinct_group_splits_and_pinned_speaker_keeps_the_name() {
        let d = super::super::OnlineDiarizer::new(std::sync::Arc::new(
            super::super::FakeSpeakerEmbedder::new(),
        ));
        let mut inner = d.inner.lock().unwrap();
        inner.next_speaker_num = 2;
        inner.segments = (0..7).map(segment).collect();
        inner.segments[0].pinned = true;
        for s in &mut inner.segments[3..] {
            s.embedding = Some(vec![0., 1.]);
        }
        let moved = run_agglomerative_recluster(&mut inner);
        assert_eq!(moved.len(), 4);
        assert_eq!(inner.segments[0].participant_id, "spk_1");
        assert_eq!(inner.segments[6].participant_id, "spk_2");
        assert_eq!(inner.clusters.len(), 2);
        assert!(run_agglomerative_recluster(&mut inner).is_empty());
    }
}
