//! Local citation checks must refer to the exact excerpt and claim the judge saw.
use async_trait::async_trait;
use ow_ai::{error::CancelToken, judge::FastJudge};
use ow_meeting::{
    export::export_markdown,
    intel::CitationVerifier,
    state::{ActorType, MeetingState, MeetingStateStore},
};
use serde_json::{Value, json};
use std::sync::Arc;

struct Verdict {
    result: Option<Value>,
    edit_during_inference: Option<Arc<MeetingStateStore>>,
}

#[async_trait]
impl FastJudge for Verdict {
    fn model(&self) -> String {
        "test-model".into()
    }
    fn is_local(&self) -> bool {
        true
    }
    async fn judge(
        &self,
        state: &Value,
        questions: &Value,
        _: Option<f64>,
        _: &CancelToken,
    ) -> Option<Value> {
        assert_eq!(questions["q"]["type"], "choice");
        assert_eq!(state["claim"]["data"]["deadline"], "Friday");
        assert_eq!(state["citations"][0]["text"], "Maybe Friday");
        assert!(
            state["citations"][0]
                .get("speaker_participant_id")
                .is_some()
        );
        assert!(!state.to_string().contains("private"));
        if let Some(store) = &self.edit_during_inference {
            assert!(
                store.apply(
                    ActorType::Host,
                    None,
                    &[json!({"op":"add_term_correction","heard":"Friday","replacement":"Tuesday"})]
                )[0]
                .ok
            );
        }
        self.result.clone()
    }
}

fn fixture() -> Arc<MeetingStateStore> {
    let store = Arc::new(MeetingStateStore::new(
        MeetingState::new("mt_review", "Planning"),
        None,
    ));
    store.append_segments(vec![
        serde_json::from_value(json!({"id":"sg_1","seq":1,"start_s":0,"end_s":1,"text":"Maybe Friday","channel":"mic"})).unwrap(),
        serde_json::from_value(json!({"id":"sg_2","seq":2,"start_s":1,"end_s":2,"text":"private","channel":"mic"})).unwrap()
    ]).unwrap();
    let added=store.apply(ActorType::Agent,None,&[
        json!({"op":"add_item","card":"action_items","text":"Deliver on Friday","data":{"deadline":"Friday"},"evidence":["sg_1"]}),
        json!({"op":"add_item","card":"timeline","data":{"start_s":1},"text":"private","evidence":["sg_2"]})
    ]);
    assert!(added.iter().all(|r| r.ok), "{added:?}");
    store
}

#[tokio::test]
async fn verdicts_keep_conflicts_separate_from_uncertainty_and_export_them() {
    for (result, expected, label) in [
        (
            Some(json!({"q":{"choice":"contradicted","confidence":0.7}})),
            "contradicted",
            "Citation conflicts with claim",
        ),
        (
            Some(json!({"q":{"choice":"supported","confidence":0.69}})),
            "uncertain",
            "Citation uncertain",
        ),
        (
            Some(json!({"q":{"choice":"unsupported","confidence":0.95}})),
            "unsupported",
            "Check citation",
        ),
        (None, "unavailable", "Citation check unavailable"),
    ] {
        let store = fixture();
        let verifier = CitationVerifier::new(Some(Arc::new(Verdict {
            result,
            edit_during_inference: None,
        })));
        assert_eq!(verifier.verify_store(&store).await.unwrap(), 1);
        let st = store.snapshot();
        let item = &st.cards["action_items"][0];
        let check = &st.citation_checks[&item.id];
        assert_eq!(check.status, expected);
        assert!(!check.supported);
        assert_eq!(check.revision, Some(item.revision));
        assert!(export_markdown(&st, &store.segments()).contains(label));
        assert_eq!(verifier.verify_store(&store).await.unwrap(), 0);
        assert!(store.apply(ActorType::Host,None,&[json!({"op":"reassign_segment_speaker","segment_id":"sg_1","participant_id":null})])[0].ok);
        assert!(store.snapshot().citation_checks[&item.id].invalidated);
        assert!(!export_markdown(&store.snapshot(), &store.segments()).contains(label));
    }
}

#[tokio::test]
async fn no_publication_when_a_user_corrects_the_cited_words_mid_check() {
    let store = fixture();
    let judge = Verdict {
        result: Some(json!({"q":{"choice":"supported","confidence":1.0}})),
        edit_during_inference: Some(store.clone()),
    };
    let verifier = CitationVerifier::new(Some(Arc::new(judge)));
    assert_eq!(verifier.verify_store(&store).await.unwrap(), 0);
    assert!(store.snapshot().citation_checks.is_empty());
    assert_eq!(store.segments()[0].text, "Maybe Tuesday");
}

#[tokio::test]
async fn one_unavailable_excerpt_is_enough_for_missing_without_sending_partial_evidence() {
    let mut state = fixture().snapshot();
    state.cards.get_mut("action_items").unwrap()[0]
        .evidence
        .push("sg_removed".into());
    let id = state.cards["action_items"][0].id.clone();
    let store = MeetingStateStore::new(state, None);
    let verifier = CitationVerifier::new(Some(Arc::new(Verdict {
        result: None,
        edit_during_inference: None,
    })));
    assert_eq!(verifier.verify_store(&store).await.unwrap(), 1);
    assert_eq!(store.snapshot().citation_checks[&id].status, "missing");
}
