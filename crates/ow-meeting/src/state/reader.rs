//! Stage saved-meeting corrections as host operations, then commit one database transaction.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ReaderSpeaker {
    /// Missing for a participant the user just added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ReaderLine {
    pub id: String,
    pub text: Option<String>,
    pub speaker: Option<String>,
    pub use_channel: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct ReaderEdit {
    pub revision: String,
    pub title: Option<String>,
    pub notes: Option<String>,
    pub speakers: Vec<ReaderSpeaker>,
    pub lines: Vec<ReaderLine>,
}

fn host(state: &mut MeetingState, lines: &mut [StoredSegment], op: Value) -> MeetingResult<()> {
    let result = apply_single_op(state, lines, ActorType::Host, None, &op);
    if !result.ok {
        return Err(MeetingError::Validation(
            result
                .reason
                .unwrap_or_else(|| "Invalid meeting edit.".into()),
        ));
    }
    Ok(())
}

fn participant(state: &mut MeetingState, name: &str) -> MeetingResult<String> {
    let mut matches = state
        .participants
        .iter()
        .filter(|p| p.display_name.eq_ignore_ascii_case(name.trim()));
    if let Some(person) = matches.next() {
        if matches.next().is_some() {
            return Err(MeetingError::Validation(
                "Give speakers distinct names before assigning lines.".into(),
            ));
        }
        return Ok(person.id.clone());
    }
    let id = new_prefixed_id("p");
    host(
        state,
        &mut [],
        json!({"op":"upsert_participant","id":id,"display_name":name,"is_provisional":false}),
    )?;
    Ok(id)
}

pub fn save(repo: &MeetingsRepository, row: &Meeting, edit: &ReaderEdit) -> MeetingResult<()> {
    if !matches!(
        row.status.as_str(),
        "completed" | "ended" | "failed" | "canceled" | "cancelled"
    ) || edit.revision != row.updated_at.to_rfc3339()
    {
        return Err(MeetingError::Validation(
            "The meeting changed. Refresh it before editing.".into(),
        ));
    }
    let (mut state, keys) = MeetingStateStore::saved_state(repo, &row.id)?;
    let original = state.participants.clone();
    if let Some(title) = &edit.title {
        host(&mut state, &mut [], json!({"op":"set_title","text":title}))?;
    }
    for speaker in &edit.speakers {
        if let Some(key) = &speaker.key {
            // Linked rows follow this rename in write_state_and_segments.
            host(
                &mut state,
                &mut [],
                json!({"op":"rename_participant","participant_id":key,"display_name":speaker.name}),
            )?;
        } else {
            participant(&mut state, &speaker.name)?;
        }
    }

    let mut changes = Vec::new();
    if !edit.lines.is_empty() {
        let mut lines: std::collections::HashMap<_, _> = repo
            .list_segments(&row.id)?
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();
        for input in &edit.lines {
            let line = lines.remove(&input.id).ok_or_else(|| {
                MeetingError::Validation(
                    "A transcript line changed. Refresh the meeting before editing.".into(),
                )
            })?;
            let key = line
                .speaker_id
                .as_ref()
                .and_then(|id| keys.get(id).cloned());
            let before = StoredSegment::from_saved(line, key);
            let mut after = before.clone();
            if let Some(text) = &input.text {
                host(
                    &mut state,
                    std::slice::from_mut(&mut after),
                    json!({"op":"revise_segment_text","segment_id":input.id,"text":text}),
                )?;
            }
            if input.use_channel {
                after.speaker_participant_id = None;
                after.speaker_label = None;
                after.speaker_pinned = true;
            } else if let Some(name) = &input.speaker {
                let id = participant(&mut state, name)?;
                host(
                    &mut state,
                    std::slice::from_mut(&mut after),
                    json!({"op":"reassign_segment_speaker","segment_id":input.id,"participant_id":id}),
                )?;
            }
            if let Some(change) = segment_edit(&before, &after) {
                changes.push(change);
            }
        }
    }

    let speakers: Vec<_> = diff_participants(&original, &state.participants)
        .into_iter()
        .map(|person| UpsertSpeaker {
            meeting_id: row.id.clone(),
            speaker_key: person.id,
            display_name: person.display_name,
            role: person.kind.to_string(),
            is_provisional: person.is_provisional,
            color: None,
        })
        .collect();
    // Preserve unknown fields from imports and future versions of the meeting document.
    let mut document = match row.state_json.as_deref() {
        Some(raw) => serde_json::from_str::<Value>(raw)?,
        None => serde_json::to_value(&state)?,
    };
    if !document.is_object() {
        return Err(MeetingError::Validation(
            "Invalid saved meeting document.".into(),
        ));
    }
    document["meeting_id"] = json!(row.id);
    document["seq"] = json!(state.seq.saturating_add(1));
    document["title"] = json!(state.title);
    if !speakers.is_empty() {
        // Python keys participants by ID. Preserve its shape, dates and
        // unmodeled fields, including the provenance of untouched names.
        if let Some(people) = document["participants"].as_object_mut() {
            for speaker in &speakers {
                let key = &speaker.speaker_key;
                let person = people.entry(key.clone()).or_insert_with(|| json!({}));
                if !person.is_object() {
                    return Err(MeetingError::Validation(
                        "Invalid participant in the saved meeting.".into(),
                    ));
                }
                person["id"] = json!(key);
                person["display_name"] = json!(speaker.display_name);
                person["kind"] = json!(speaker.role);
                person["is_provisional"] = json!(speaker.is_provisional);
                person["name_source"] = json!("human");
                person["updated_at"] = json!(chrono::Utc::now().to_rfc3339());
            }
        } else {
            document["participants"] = json!(state.participants);
        }
    }
    if changes.iter().any(|line| line.text.is_some()) {
        document["scoped_corrections"] = json!(state.scoped_corrections);
        document["citation_checks"] = json!(state.citation_checks);
    }
    repo.write_state_and_segments(
        &row.id,
        edit.title.as_ref().map(|_| state.title.as_str()),
        &row.status,
        row.ended_at,
        None,
        edit.notes.as_deref(),
        &document.to_string(),
        &speakers,
        &[],
        TranscriptChange::ReaderEdit {
            previous: row,
            edits: &changes,
        },
    )?;
    Ok(())
}
