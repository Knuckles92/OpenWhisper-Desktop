//! The user approves one system track. Only PCM from that track and anonymous
//! reference labels go to the provider. Speaker identity stays in the store.

use std::collections::{BTreeMap, HashMap, HashSet};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{AudioChannel, CloudSpeakerTurn, SessionWav, StoredSegment};
use crate::capture::{f32_to_pcm16_le, pcm16_le_to_f32, resample_to_16k, write_pcm_wav};
use crate::state::{Participant, ParticipantKind};

// Reserve space for the WAV header, multipart fields and up to four 10 s clips.
pub(super) const WINDOW_BYTES: usize = 20 * 1024 * 1024;
const MAX_CLIPS: usize = 4;
const OVERLAP_SECONDS: usize = 2;

pub(super) fn references<'a>(
    people: &'a [Participant],
    lines: &[StoredSegment],
    origin: f64,
) -> Vec<(&'a str, (f64, f64))> {
    people
        .iter()
        .filter(|p| p.kind == ParticipantKind::OthersCluster && !p.is_provisional)
        .filter_map(|person| {
            let line = lines
                .iter()
                .filter(|s| {
                    s.channel == AudioChannel::Others.wire_name()
                        && s.speaker_participant_id.as_ref() == Some(&person.id)
                        && s.end_s > origin.max(s.start_s)
                })
                .max_by(|a, b| {
                    // Prefer a turn which can be reassigned, then the longest clip.
                    b.speaker_pinned
                        .cmp(&a.speaker_pinned)
                        .then_with(|| (a.end_s - a.start_s).total_cmp(&(b.end_s - b.start_s)))
                })?;
            Some((
                person.id.as_str(),
                ((line.start_s - origin).max(0.), line.end_s - origin),
            ))
        })
        .take(MAX_CLIPS)
        .collect()
}

fn anonymous_label(index: usize) -> String {
    format!("voice_{}", index + 1)
}

fn encode(pcm: &[u8], rate: u32) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(pcm.len() + 128);
    write_pcm_wav(&mut bytes, pcm, pcm.len() as u64, rate).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn clip(wav: &mut SessionWav, start_s: f64, end_s: f64) -> Result<Option<String>, String> {
    let rate = wav.rate as usize;
    let start = ((start_s * rate as f64).round() as usize).min(wav.samples);
    let end = ((end_s * rate as f64).round() as usize).min(wav.samples);
    if end <= start || wav.samples < 2 * rate {
        return Ok(None);
    }
    // Center short or very long examples on the original speaker turn.
    let length = (end - start).clamp(2 * rate, 10 * rate);
    let first = (start + (end - start) / 2)
        .saturating_sub(length / 2)
        .min(wav.samples - length);
    let mut pcm = wav.read(first..first + length).map_err(|e| e.to_string())?;
    if wav.rate != 16_000 {
        pcm = f32_to_pcm16_le(&resample_to_16k(&pcm16_le_to_f32(&pcm), wav.rate));
    }
    let data = STANDARD.encode(encode(&pcm, 16_000)?);
    Ok(Some(format!("data:audio/wav;base64,{data}")))
}

/// Decode each bounded window before changing a single transcript label.
/// Relative provider times are converted back to the session clock here.
pub(super) fn decode(
    wav: &mut SessionWav,
    ranges: &[(f64, f64)],
    budget: usize,
    mut request: impl FnMut(&[u8], &[(String, String)]) -> Result<Vec<CloudSpeakerTurn>, String>,
) -> Result<Vec<CloudSpeakerTurn>, String> {
    let length = budget.saturating_sub(128) / 2;
    let overlap = OVERLAP_SECONDS * wav.rate as usize;
    if wav.samples == 0 || length <= overlap {
        return Err("Invalid meeting audio length.".into());
    }
    let mut clips = Vec::new();
    let mut voices = HashMap::new();
    for (index, &(start, end)) in ranges.iter().take(MAX_CLIPS).enumerate() {
        if let Some(data) = clip(wav, start, end)? {
            let alias = anonymous_label(index);
            voices.insert(alias.clone(), alias.clone());
            clips.push((alias, data));
        }
    }
    let mut all = Vec::new();
    let mut start = 0usize;
    loop {
        let end = start.saturating_add(length).min(wav.samples);
        let pcm = wav.read(start..end).map_err(|e| e.to_string())?;
        let audio = encode(&pcm, wav.rate)?;
        drop(pcm);
        let mut turns = request(&audio, &clips)?;
        let offset = start as f64 / f64::from(wav.rate);
        for turn in &mut turns {
            if let Some(local) = voices.get(&turn.speaker) {
                turn.speaker.clone_from(local);
            }
            turn.start_s += offset;
            turn.end_s += offset;
        }
        if end < wav.samples && clips.len() < MAX_CLIPS {
            // Reuse the longest examples of new voices across later windows.
            let mut candidates: Vec<_> = turns.iter().collect();
            candidates.sort_by(|a, b| (b.end_s - b.start_s).total_cmp(&(a.end_s - a.start_s)));
            for turn in candidates {
                if clips.len() == MAX_CLIPS {
                    break;
                }
                if voices.values().any(|name| name == &turn.speaker) {
                    continue;
                }
                if let Some(data) = clip(wav, turn.start_s, turn.end_s)? {
                    let alias = format!("anchor_{}", clips.len() + 1);
                    voices.insert(alias.clone(), turn.speaker.clone());
                    clips.push((alias, data));
                }
            }
        }
        all.extend(turns);
        if end == wav.samples {
            break;
        }
        start = end - overlap;
    }
    Ok(all)
}

fn matching_turn<'a>(
    line: &StoredSegment,
    origin: f64,
    turns: &'a [CloudSpeakerTurn],
) -> Option<&'a str> {
    let mut best = None;
    let mut longest = 0.;
    let mut first = f64::INFINITY;
    for turn in turns {
        let overlap = line.end_s.min(origin + turn.end_s) - line.start_s.max(origin + turn.start_s);
        if overlap > 0.
            && (overlap > longest + 1e-6
                || ((overlap - longest).abs() <= 1e-6 && turn.start_s < first))
        {
            best = Some(turn.speaker.as_str());
            longest = overlap;
            first = turn.start_s;
        }
    }
    best
}

/// Prefer an explicit voice match. Otherwise reuse the most common local
/// participant once, letting the strongest match win a tie between voices.
pub(super) fn assignments(
    people: &[Participant],
    lines: &[StoredSegment],
    origin: f64,
    turns: &[CloudSpeakerTurn],
    known: &[(&str, (f64, f64))],
) -> (Vec<Value>, usize) {
    let local: HashSet<_> = people
        .iter()
        .filter(|p| p.kind == ParticipantKind::OthersCluster)
        .map(|p| p.id.as_str())
        .collect();
    let mut groups = BTreeMap::<&str, Vec<&StoredSegment>>::new();
    for line in lines {
        if line.channel == AudioChannel::Others.wire_name()
            && !line.speaker_pinned
            && let Some(voice) = matching_turn(line, origin, turns)
        {
            groups.entry(voice).or_default().push(line);
        }
    }
    let mut chosen = HashMap::new();
    let mut claimed = HashSet::new();
    for (index, &(id, _)) in known.iter().enumerate() {
        let alias = anonymous_label(index);
        if local.contains(id) && groups.contains_key(alias.as_str()) {
            claimed.insert(id);
            chosen.insert(alias, id);
        }
    }
    let mut votes = Vec::new();
    for (&voice, rows) in &groups {
        if chosen.contains_key(voice) {
            continue;
        }
        let mut counts = HashMap::new();
        for row in rows {
            if let Some(id) = row.speaker_participant_id.as_deref()
                && local.contains(id)
            {
                *counts.entry(id).or_insert(0usize) += 1;
            }
        }
        if let Some((count, id)) = counts.into_iter().map(|(id, count)| (count, id)).max() {
            votes.push((
                std::cmp::Reverse(count),
                std::cmp::Reverse(rows.len()),
                voice,
                id,
            ));
        }
    }
    votes.sort_unstable();
    for (_, _, voice, id) in votes {
        if claimed.insert(id) {
            chosen.insert(voice.to_owned(), id);
        }
    }
    let mut ops = Vec::new();
    let mut updated = 0;
    for (voice, rows) in groups {
        let id = if let Some(id) = chosen.get(voice) {
            (*id).to_owned()
        } else {
            // A provider's label (e.g. "A") is scoped to one request. Reusing it
            // as an ID could overwrite an unrelated human rename on a later pass.
            let id = format!("oai_{}", uuid::Uuid::new_v4().simple());
            ops.push(
                json!({"op":"upsert_participant","id":id,"display_name":voice,
                "kind":"others_cluster","is_provisional":true}),
            );
            id
        };
        for row in rows {
            if row.speaker_participant_id.as_ref() != Some(&id) {
                ops.push(json!({"op":"reassign_segment_speaker","segment_id":row.id,"participant_id":id}));
                updated += 1;
            }
        }
    }
    (ops, updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::write_wav_pcm16;
    use crate::state::{ActorType, MeetingState, MeetingStateStore};

    fn turn(name: &str, start_s: f64, end_s: f64) -> CloudSpeakerTurn {
        CloudSpeakerTurn {
            speaker: name.into(),
            start_s,
            end_s,
        }
    }

    #[test]
    fn overlapping_windows_reuse_aliases_and_discard_partial_results_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("session_loopback.wav");
        // Exercise the production size threshold. The last six seconds need
        // a second request, with two more seconds of overlapping context.
        let rate = 16_000;
        let length = (WINDOW_BYTES - 128) / 2;
        write_wav_pcm16(&path, &vec![0.2; length + 6 * rate], rate as u32).unwrap();
        let mut wav = SessionWav::open(&path).unwrap();
        let mut durations = Vec::new();
        let turns = decode(&mut wav, &[(0., 15.)], WINDOW_BYTES, |audio, clips| {
            assert!(audio.len() <= WINDOW_BYTES);
            durations.push(hound::WavReader::new(audio).unwrap().duration() as usize);
            assert_eq!(clips[0].0, "voice_1");
            let clip = STANDARD
                .decode(clips[0].1.split_once(',').unwrap().1)
                .unwrap();
            assert_eq!(
                hound::WavReader::new(&clip[..]).unwrap().duration(),
                160_000
            );
            if durations.len() == 1 {
                assert_eq!(clips.len(), 1);
                Ok(vec![turn("voice_1", 0., 4.), turn("A", 4., 9.)])
            } else {
                assert_eq!(clips.len(), 2);
                assert_eq!(clips[1].0, "anchor_2");
                Ok(vec![turn("anchor_2", 2., 7.)])
            }
        })
        .unwrap();
        assert_eq!(durations, [length, 8 * rate]);
        assert_eq!(turns[2].speaker, "A");
        assert_eq!(turns[2].start_s, length as f64 / rate as f64);
        let mut n = 0;
        let failed = decode(&mut wav, &[], 128 + 8 * rate, |_, _| {
            n += 1;
            if n == 1 {
                Ok(vec![turn("B", 0., 3.)])
            } else {
                Err("Stopped".into())
            }
        });
        assert_eq!(failed.unwrap_err(), "Stopped");
        assert_eq!(n, 2);
    }

    #[test]
    fn aliases_and_majority_votes_preserve_names_pins_and_channel_resets() {
        let store = MeetingStateStore::new(MeetingState::new("m", "Demo"), None);
        let people = [
            json!({"op":"upsert_participant","id":"oai_a","display_name":"Renamed Alex"}),
            json!({"op":"upsert_participant","id":"spk_7","display_name":"Em","is_provisional":true}),
        ];
        assert!(
            store
                .apply(ActorType::System, None, &people)
                .iter()
                .all(|r| r.ok)
        );
        let mut lines: Vec<_> = (0..8)
            .map(|n| StoredSegment {
                id: format!("sg_{n}"),
                seq: n + 1,
                start_s: 20. + n as f64 * 3.,
                end_s: 23. + n as f64 * 3.,
                text: format!("Secret line {n}"),
                channel: "loopback".into(),
                speaker_participant_id: None,
                speaker_label: None,
                speaker_pinned: false,
                speaker_source: "channel".into(),
            })
            .collect();
        lines[0].speaker_participant_id = Some("oai_a".into());
        lines[0].speaker_label = Some("Renamed Alex".into());
        lines[0].speaker_pinned = true;
        lines[1].speaker_pinned = true;
        lines[2].channel = "mic".into();
        for line in &mut lines[4..7] {
            line.speaker_participant_id = Some("spk_7".into());
            line.speaker_label = Some("Em".into());
        }
        store.append_segments(lines.clone()).unwrap();
        let state = store.snapshot();
        let known = references(&state.participants, &lines, 20.);
        assert_eq!(known, [("oai_a", (0., 3.))]);
        let turns = vec![
            turn("voice_1", 0., 12.),
            turn("A", 12., 15.),
            turn("B", 15., 22.5),
            turn("A", 22.5, 24.),
        ];
        let (ops, count) = assignments(&state.participants, &lines, 20., &turns, &known);
        assert_eq!(count, 3);
        assert!(
            store
                .apply(ActorType::System, Some("openai_speakers"), &ops)
                .iter()
                .all(|r| r.ok)
        );
        let saved = store.segments();
        assert_eq!(&saved[..3], &lines[..3]);
        assert_eq!(saved[3].speaker_label.as_deref(), Some("Renamed Alex"));
        assert_eq!(saved[4].speaker_label.as_deref(), Some("A"));
        assert_ne!(saved[4].speaker_participant_id.as_deref(), Some("oai_a"));
        // The longer local majority gets "Em". On equal overlap the earlier turn wins.
        assert_eq!(saved[7].speaker_label.as_deref(), Some("Em"));
        let (rerun, count) = assignments(&state.participants, &saved[..3], 20., &turns, &known);
        assert!(rerun.is_empty());
        assert_eq!(count, 0);
    }
}
