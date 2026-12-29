//! Developer meeting from Python's meeting/dev_fixture.py. Use the same
//! participant, transcript, card and evidence writers as a live meeting.
use serde_json::{Value, json};

use crate::error::{MeetingError, MeetingResult};
use crate::state::{ActorType, MeetingStateStore, OpResult, StoredSegment};

pub const TITLE: &str = "Demo Planning Sync";
pub(super) const MESSAGE: &str = "Demo meeting loaded — no audio is being captured.";
pub(super) const DURATION_SECS: u64 = 376;

fn apply(store: &MeetingStateStore, ops: &[Value]) -> MeetingResult<Vec<OpResult>> {
    let results = store.apply(ActorType::System, Some("demo"), ops);
    if let Some(result) = results.iter().find(|r| !r.ok) {
        return Err(MeetingError::Validation(format!(
            "Could not load demo meeting ({}): {}",
            result.op,
            result.reason.as_deref().unwrap_or("operation rejected")
        )));
    }
    Ok(results)
}

pub(super) fn seed(store: &MeetingStateStore) -> MeetingResult<()> {
    apply(
        store,
        &[
            json!({"op":"upsert_participant", "id":"p_jordan", "display_name":"Jordan",
            "kind":"others_cluster", "is_provisional":false}),
            json!({"op":"upsert_participant", "id":"p_sam", "display_name":"Sam",
            "kind":"others_cluster", "is_provisional":false}),
        ],
    )?;

    let turns: Vec<(&str, f64, f64, &str)> = serde_json::from_str(include_str!("demo.json"))?;
    let mut segments = Vec::with_capacity(turns.len());
    for (key, start_s, end_s, text) in turns {
        let name = match key {
            "me" => "Me",
            "sam" => "Sam",
            "jordan" => "Jordan",
            _ => return Err(MeetingError::Validation("Unknown demo participant".into())),
        };
        segments.push(StoredSegment {
            id: String::new(),
            seq: 0,
            start_s,
            end_s,
            text: text.into(),
            channel: if key == "me" { "mic" } else { "loopback" }.into(),
            speaker_participant_id: Some(format!("p_{key}")),
            speaker_label: Some(name.into()),
            speaker_pinned: false,
            speaker_source: if key == "me" { "channel" } else { "diarizer" }.into(),
        });
    }
    let segments = store.append_segments(segments)?;
    let evidence = |indexes: &[usize]| -> Vec<&str> {
        indexes.iter().map(|i| segments[*i].id.as_str()).collect()
    };
    let results = apply(
        store,
        &[
            json!({"op":"set_topic","text":"Q3 roadmap and June beta","evidence":evidence(&[3,5])}),
            json!({"op":"set_rolling_summary","text":"The team is aligning on a June beta, FastAPI for the backend, and an RFC this week. A vendor license delay is the main risk.","evidence":evidence(&[3,5,9])}),
            json!({"op":"add_item","card":"key_points","text":"Ship the beta in June","evidence":evidence(&[3])}),
            json!({"op":"add_item","card":"decisions","text":"Use FastAPI for the dashboard backend","evidence":evidence(&[5,6])}),
            json!({"op":"add_item","card":"action_items","text":"Draft the RFC this week","data":{},"evidence":evidence(&[7])}),
            json!({"op":"add_item","card":"risks","text":"Vendor delay on the speech model license","data":{"severity":"high"},"evidence":evidence(&[9])}),
            json!({"op":"add_item","card":"timeline","text":"Kickoff done","data":{"start_s":4.0},"evidence":evidence(&[0])}),
            json!({"op":"ask_question","text":"Is the June deadline firm?","evidence":evidence(&[15])}),
        ],
    )?;
    let decision = results[3]
        .target_id
        .as_deref()
        .ok_or_else(|| MeetingError::Validation("Missing demo decision ID".into()))?;
    apply(
        store,
        &[
            json!({"op":"confirm_item","id":decision}),
            json!({"op":"pin_item","id":decision}),
        ],
    )?;
    Ok(())
}
