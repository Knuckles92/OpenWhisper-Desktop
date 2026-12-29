//! Pick once in Rust so the agent and every dashboard highlight the same insights.
use super::{AuthorType, CARD_KEYS, CardItem, ItemStatus, MeetingState};
use std::collections::HashSet;

fn touched(i: &CardItem) -> bool {
    i.confirmed || matches!(i.status.as_str(), "edited" | "confirmed")
}

fn tokens(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn overlaps(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let shared = a.intersection(b).count();
    let small = a.len().min(b.len());
    shared * 5 >= 3 * (a.len() + b.len() - shared) || (small >= 4 && shared * 4 >= small * 3)
}

impl MeetingState {
    #[must_use]
    pub fn spotlight(&self) -> Vec<&CardItem> {
        let mut ranked: Vec<_> = CARD_KEYS
            .iter()
            .filter(|key| !matches!(**key, "user_notes" | "live_notes"))
            .filter_map(|key| self.cards.get(*key))
            .flatten()
            .filter(|i| {
                let sample = i.author_type == AuthorType::System
                    && i.author_id.as_deref() == Some("state_repair")
                    && i.data["insight_synthesized"] != true;
                i.status != ItemStatus::Removed
                    && (i.pinned || touched(i) || (i.card != "timeline" && !sample))
            })
            .collect();
        ranked.sort_by_key(|i| {
            std::cmp::Reverse((
                i.pinned,
                touched(i),
                if i.updated_at.is_empty() {
                    &i.created_at
                } else {
                    &i.updated_at
                },
            ))
        });
        let mut picks: Vec<&CardItem> = Vec::new();
        let mut words = Vec::new();
        for distinct in [true, false] {
            for item in &ranked {
                if picks
                    .iter()
                    .any(|i| i.id == item.id || (distinct && i.card == item.card))
                {
                    continue;
                }
                let next = tokens(&item.text);
                if words.iter().any(|old| overlaps(&next, old)) {
                    continue;
                }
                words.push(next);
                picks.push(item);
                if picks.len() == 3 {
                    return picks;
                }
            }
        }
        picks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn human_choices_and_category_diversity_survive_repeated_claims() {
        let mut state = MeetingState::new("m", "Review");
        for (id, card, text, pinned) in [
            ("n", "user_notes", "written by the user", true),
            ("t", "timeline", "Planning", false),
            ("a", "decisions", "Ship the presentation by Friday", true),
            ("b", "decisions", "Buy an extra microphone", false),
            (
                "c",
                "action_items",
                "Ship the presentation by Friday morning",
                false,
            ),
            ("d", "key_points", "Reserve five seats on the train", false),
            ("e", "risks", "The power supply could be delayed", false),
        ] {
            state.cards.get_mut(card).unwrap().push(
                serde_json::from_value(json!({
                    "id":id,"card":card,"text":text,"pinned":pinned,"created_at":"","updated_at":""
                }))
                .unwrap(),
            );
        }
        let chosen = state
            .spotlight()
            .into_iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(chosen, ["a", "d", "e"]);
        let prompt = crate::agent::charter::render_compact_state(&state);
        assert!(prompt.contains("Top Insights"));
    }
}
