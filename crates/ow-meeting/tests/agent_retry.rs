use ow_meeting::refinalize::{RefinalizeCoordinator, agent_retry_steps};
use ow_meeting::state::{FinalizationDocument, FinalizationStepState};

#[test]
fn a_failed_decode_only_retries_locally_and_speaker_uploads_stay_desktop_only() {
    let failed = |key: &str| FinalizationStepState {
        key: key.into(),
        label: key.into(),
        detail: String::new(),
        status: "failed".into(),
    };
    let mut doc = FinalizationDocument::default();
    assert!(agent_retry_steps("failed", Some(&doc)).is_err());
    doc.steps.push(failed("speaker_id"));
    assert!(agent_retry_steps("speaker_id", Some(&doc)).is_err());
    assert!(agent_retry_steps("failed", Some(&doc)).is_err());
    doc.steps.push(failed("redecode"));
    assert_eq!(
        agent_retry_steps("failed", Some(&doc)).unwrap(),
        ["retranscribe"]
    );
    doc.steps.push(failed("cleanup_report"));
    assert_eq!(
        agent_retry_steps("", Some(&doc)).unwrap(),
        ["retranscribe", "insights"]
    );
    assert_eq!(
        agent_retry_steps("report", Some(&doc)).unwrap(),
        ["insights"]
    );
}

#[test]
fn in_flight_jobs_follow_claim_lifetimes() {
    let coordinator = RefinalizeCoordinator::new();
    let first = coordinator.claim("m_b").unwrap();
    let second = coordinator.claim("m_a").unwrap();
    assert_eq!(coordinator.in_flight_ids(), ["m_a", "m_b"]);
    drop(first);
    assert_eq!(coordinator.in_flight_ids(), ["m_a"]);
    drop(second);
    assert!(coordinator.in_flight_ids().is_empty());
}
