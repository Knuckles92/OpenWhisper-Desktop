//! Shared reader and export rendering for meeting intelligence.
use std::collections::HashMap;

use crate::state::{
    AuthorType, CardItem, ItemStatus, MeetingState, ParticipantKind, QuestionStatus, ReportStatus,
    StoredSegment,
};

use super::{demote_headings, format_mmss, local_time};

pub(super) fn append_report(out: &mut String, state: &MeetingState, segments: &[StoredSegment]) {
    append_topic(out, state);
    if !state.edited_notes.trim().is_empty() {
        out.push_str(&format!("## Notes\n\n{}\n\n", state.edited_notes.trim()));
    }
    let corrections = state.clarifications().collect::<Vec<_>>();
    if !corrections.is_empty() {
        out.push_str("## User Clarifications\n\nThese corrections supersede earlier wording on the same points.\n\n");
        for correction in corrections {
            out.push_str(&format!("- {correction}\n"));
        }
        out.push('\n');
    }
    if !state.rolling_summary.trim().is_empty() {
        out.push_str(&format!(
            "## Summary\n\n{}\n\n",
            state.rolling_summary.trim()
        ));
    }
    append_pulses(out, state);

    let evidence: HashMap<_, _> = segments
        .iter()
        .map(|seg| (seg.id.as_str(), seg.start_s))
        .collect();
    for (key, heading) in [
        ("live_notes", "Meeting Notes"),
        ("key_points", "Key Points"),
        ("decisions", "Decisions"),
        ("action_items", "Action Items"),
        ("risks", "Risks"),
        ("timeline", "Timeline"),
        ("user_notes", "Your Notes"),
    ] {
        let Some(items) = state.cards.get(key) else {
            continue;
        };
        let mut visible: Vec<_> = items
            .iter()
            .filter(|item| item.status != ItemStatus::Removed && !item.text.trim().is_empty())
            .collect();
        if visible.is_empty() {
            continue;
        }
        out.push_str(&format!("## {heading}\n\n"));
        if key == "action_items" {
            append_actions(out, state, &visible);
            continue;
        }
        if key == "live_notes" {
            let order = |item: &CardItem| {
                start_s(item)
                    .or_else(|| local_time(&item.created_at).map(|time| time.timestamp() as f64))
                    .unwrap_or(0.)
            };
            visible.sort_by(|a, b| order(a).total_cmp(&order(b)));
        }
        for item in visible {
            let mut text = item_text(state, item);
            let prefix = match key {
                "timeline" | "user_notes" => timestamp(start_s(item)),
                "key_points" => timestamp(
                    item.evidence
                        .iter()
                        .filter_map(|id| evidence.get(id.as_str()).copied())
                        .filter(|s| s.is_finite() && *s >= 0.)
                        .min_by(f64::total_cmp),
                ),
                "risks" => field(item, "severity")
                    .map(|s| format!("**[{s}]** "))
                    .unwrap_or_default(),
                "live_notes" => {
                    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    let stamp = start_s(item).map(format_mmss);
                    let label = [stamp.as_deref(), field(item, "heading")]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" ");
                    if label.is_empty() {
                        String::new()
                    } else {
                        format!("**{label}** — ")
                    }
                }
                _ => String::new(),
            };
            out.push_str(&format!("- {prefix}{text}\n"));
        }
        out.push('\n');
    }
    append_questions(out, state);
    append_custom_reports(out, state);
}

fn field<'a>(item: &'a CardItem, name: &str) -> Option<&'a str> {
    item.data[name]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn append_topic(out: &mut String, state: &MeetingState) {
    if state.topic.trim().is_empty() {
        return;
    }
    out.push_str(&format!("## Topic\n\n{}\n\n", state.topic.trim()));
    let Some(history) = state
        .runtime
        .get("topic_history")
        .and_then(|v| v.as_array())
    else {
        return;
    };
    let mut first = true;
    // The last entry is the current topic displayed above.
    for entry in history.iter().take(history.len().saturating_sub(1)) {
        let Some(text) = entry["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if first {
            out.push_str("Previously:\n\n");
            first = false;
        }
        let stamp = entry["ts"]
            .as_str()
            .and_then(local_time)
            .map(|date| format!(" ({})", date.format("%H:%M")))
            .unwrap_or_default();
        out.push_str(&format!("- {text}{stamp}\n"));
    }
    if !first {
        out.push('\n');
    }
}

fn start_s(item: &CardItem) -> Option<f64> {
    let time = &item.data["start_s"];
    time.as_f64()
        .or_else(|| time.as_str()?.trim().parse().ok())
        .filter(|s| s.is_finite() && *s >= 0.)
}

fn timestamp(seconds: Option<f64>) -> String {
    seconds
        .map(|s| format!("[{}] ", format_mmss(s)))
        .unwrap_or_default()
}

fn item_text(state: &MeetingState, item: &CardItem) -> String {
    let mut text = String::new();
    if let Some(review) = state.review.items.iter().find(|r| r.item_id == item.id) {
        match review.status.as_str() {
            "open" => text.push_str("Needs verification: "),
            "skipped" => text.push_str("Provisional: "),
            "resolved" | "accepted" | "answered"
                if review.note.as_deref().is_some_and(|s| !s.trim().is_empty()) =>
            {
                text.push_str("User clarified: ");
            }
            _ => {}
        }
    } else if let Some(status) = item.data["review"]["state"].as_str() {
        match status {
            "unsupported" => text.push_str("Needs verification: "),
            "provisional" => text.push_str("Provisional: "),
            "human" => text.push_str("User clarified: "),
            _ => {}
        }
    }
    if item.author_type == AuthorType::System && item.author_id.as_deref() == Some("voice_command")
    {
        text.push_str(if item.card == "live_notes" {
            "Spoken note: "
        } else {
            "Spoken request: "
        });
    }
    text.push_str(item.text.trim());
    if let Some(check) = state.citation_checks.get(&item.id) {
        if check.invalidated || check.revision.is_some_and(|r| r != item.revision) {
            return text;
        }
        let label = if let Some(label) = citation_label(&check.status) {
            label
        } else if check.supported {
            "Citation supports claim"
        } else if item.evidence.is_empty() {
            "Missing citation"
        } else {
            "Check citation"
        };
        text.push_str(&format!(" _(Advisory: {label})_"));
    } else if let Some(label) = saved_citation_label(item) {
        text.push_str(&format!(" _(Advisory: {label})_"));
    }
    text
}

// Older imports stored the versioned verdict alongside the claim.
fn saved_citation_label(item: &CardItem) -> Option<&'static str> {
    let check = &item.data["citation_check"];
    if check["revision"].as_u64()? != item.revision {
        return None;
    }
    citation_label(check["status"].as_str()?)
}

fn citation_label(status: &str) -> Option<&'static str> {
    match status {
        "supported" => Some("Citation supports claim"),
        "contradicted" => Some("Citation conflicts with claim"),
        "unsupported" => Some("Check citation"),
        "missing" => Some("Missing citation"),
        "uncertain" => Some("Citation uncertain"),
        "unavailable" => Some("Citation check unavailable"),
        "stale" => Some("Citation needs recheck"),
        _ => None,
    }
}

fn append_actions(out: &mut String, state: &MeetingState, actions: &[&CardItem]) {
    let mut groups = [Vec::new(), Vec::new(), Vec::new()];
    for item in actions {
        let mut text = item_text(state, item);
        if let Some(due) = field(item, "deadline").or_else(|| field(item, "due_date")) {
            text.push_str(&format!(" — Due: {due}"));
        }
        let owner = field(item, "owner_participant_id")
            .and_then(|id| state.participants.iter().find(|p| p.id == id));
        match owner {
            Some(owner) if owner.kind == ParticipantKind::Me => groups[0].push(text),
            Some(owner) => {
                let name = owner.display_name.trim();
                groups[1].push(format!(
                    "{text} — {}",
                    if name.is_empty() { "Unknown" } else { name }
                ));
            }
            None => groups[2].push(text),
        }
    }
    let grouped = !groups[0].is_empty() || !groups[1].is_empty();
    for (heading, group) in ["Mine", "Others", "Unassigned"].into_iter().zip(groups) {
        if group.is_empty() {
            continue;
        }
        if grouped {
            out.push_str(&format!("**{heading}**\n\n"));
        }
        for line in group {
            out.push_str(&format!("- {line}\n"));
        }
        out.push('\n');
    }
}

fn append_pulses(out: &mut String, state: &MeetingState) {
    let mut pulses: Vec<_> = state
        .highlights
        .iter()
        .filter(|p| !p.text.trim().is_empty() && p.start_s.is_finite())
        .collect();
    if pulses.is_empty() {
        return;
    }
    pulses.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    out.push_str("## Meeting Pulses\n\nAutomatically detected moments. Labels are advisory.\n\n");
    for pulse in pulses {
        let label = match pulse.kind.as_str() {
            "decision" => "Decision",
            "disagreement" => "Disagreement",
            "commitment" => "Dated commitment",
            "number" => "Number",
            "takeaway" => "Takeaways",
            _ => "Highlight",
        };
        out.push_str(&format!(
            "- [{}] **{label}:** {}\n",
            format_mmss(pulse.start_s),
            pulse.text.trim()
        ));
    }
    out.push('\n');
}

fn append_questions(out: &mut String, state: &MeetingState) {
    let mut questions: Vec<_> = state
        .questions
        .iter()
        .filter(|q| q.status != QuestionStatus::Dismissed && !q.text.trim().is_empty())
        .collect();
    if questions.is_empty() {
        return;
    }
    questions.sort_by_key(|q| q.status != QuestionStatus::Open);
    out.push_str("## Questions\n\n");
    for q in questions {
        let answered = q.status == QuestionStatus::Resolved;
        let label = if answered { "Resolved" } else { "Open" };
        out.push_str(&format!("- **{label}:** {}\n", q.text.trim()));
        if let Some(answer) = q
            .answer_text
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            let badge = match q.resolved_by.as_deref() {
                Some("audio") => "answered from audio".to_owned(),
                Some(id) => state
                    .participants
                    .iter()
                    .find(|p| p.id == id && !p.display_name.trim().is_empty())
                    .map(|p| format!("answered by {}", p.display_name.trim()))
                    .unwrap_or_else(|| "answered by participant".into()),
                None => "answered by participant".into(),
            };
            out.push_str(&format!("  - Answer: {answer} — _{badge}_\n"));
        } else if !answered
            && let Some(text) = q
                .suggested_answer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let confidence = q
                .confidence
                .map(|score| format!(" ({:.0}% confidence)", score * 100.))
                .unwrap_or_default();
            out.push_str(&format!("  - Suggested answer{confidence}: {text}\n"));
        }
    }
    out.push('\n');
}

fn append_custom_reports(out: &mut String, state: &MeetingState) {
    let reports: Vec<_> = state
        .custom_reports
        .iter()
        .filter(|r| r.status == ReportStatus::Ready && !r.markdown.trim().is_empty())
        .collect();
    if reports.is_empty() {
        return;
    }
    out.push_str("## Custom Reports\n\n");
    for report in reports {
        let request = report
            .request
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let title = [report.title.trim(), request.as_str(), "Custom Report"]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap();
        out.push_str(&format!("### {title}\n\n"));
        if !request.is_empty() {
            out.push_str(&format!("> Requested: {request}\n\n"));
        }
        let markdown = report.markdown.trim();
        let body = markdown
            .split_once('\n')
            .filter(|(first, _)| first.trim().strip_prefix("# ").map(str::trim) == Some(title))
            .map(|(_, text)| text.trim_start_matches('\n'))
            .unwrap_or(markdown);
        out.push_str(&demote_headings(body, 3));
        out.push_str("\n\n");
    }
}
