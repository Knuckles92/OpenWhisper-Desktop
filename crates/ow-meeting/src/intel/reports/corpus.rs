//! Bounded, read-only transcript access shared by installed and API report writers.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::agent::charter::{format_segment_line, render_compact_state};
use crate::agent::tools::{
    MeetingToolHost, ReadSourceProvider, ToolCallResult, mcp_meeting_tool_definitions,
};
use crate::state::{MeetingState, StoredSegment};

pub(super) struct Corpus {
    segments: Vec<StoredSegment>,
    sources: Option<Arc<dyn ReadSourceProvider>>,
    active: AtomicBool,
}

impl Corpus {
    pub fn new(segments: Vec<StoredSegment>, sources: Option<Arc<dyn ReadSourceProvider>>) -> Self {
        Self {
            segments,
            sources,
            active: AtomicBool::new(true),
        }
    }

    pub fn tools(&self) -> Vec<Value> {
        let mut tools = vec![
            json!({"name":"read_transcript","description":"Read transcript lines between two meeting times in seconds.",
                "inputSchema":{"type":"object","properties":{"start_s":{"type":"number"},"end_s":{"type":"number"}},"required":["start_s","end_s"]}}),
            json!({"name":"search_transcript","description":"Find transcript lines by keyword, returned in chronological order.",
                "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer"}},"required":["query"]}}),
        ];
        if self.sources.is_some() {
            tools.extend(mcp_meeting_tool_definitions().into_iter().filter(|t| {
                matches!(
                    t["name"].as_str(),
                    Some("search_past_meetings" | "search_context_files")
                )
            }));
        }
        tools
    }

    pub fn prompt(&self, state: &MeetingState, request: &str) -> String {
        let digest: String = render_compact_state(state).chars().take(28_000).collect();
        let mut text =
            format!("## User request\n{request}\n\n# Meeting State\n{digest}\n# Transcript\n");
        let lines: Vec<_> = self.segments.iter().map(format_segment_line).collect();
        if lines.iter().map(|s| s.chars().count() + 1).sum::<usize>() <= 60_000 {
            text.push_str(&lines.join("\n"));
        } else {
            let mut left = 0;
            let mut right = lines.len();
            let mut head = 0;
            let mut tail = 0;
            while left < right {
                head += lines[left].chars().count() + 1;
                if head > 14_000 {
                    break;
                }
                left += 1;
            }
            while right > left {
                tail += lines[right - 1].chars().count() + 1;
                if tail > 14_000 {
                    break;
                }
                right -= 1;
            }
            text.push_str(&lines[..left].join("\n"));
            text.push_str(&format!("\n\n[{} lines omitted from {:.1}s through {:.1}s. Use read_transcript or search_transcript to check this part.]\n\n",
                right-left,self.segments[left].start_s,self.segments[right-1].end_s));
            text.push_str(&lines[right..].join("\n"));
        }
        text
    }

    fn search(&self, query: &str, limit: usize) -> String {
        fn terms(text: &str) -> HashSet<String> {
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|s| s.chars().count() > 2)
                .map(str::to_lowercase)
                .collect()
        }
        let words = terms(query);
        if words.is_empty() {
            return "Provide search terms.".into();
        }
        let mut scores: Vec<_> = self
            .segments
            .iter()
            .enumerate()
            .filter_map(|(i, seg)| {
                let count = terms(&seg.text).intersection(&words).count();
                (count > 0).then_some((std::cmp::Reverse(count), i))
            })
            .collect();
        scores.sort_unstable();
        scores.truncate(limit);
        scores.sort_unstable_by_key(|(_, i)| *i);
        clipped(scores.into_iter().map(|(_, i)| &self.segments[i]), 9000)
    }
}

fn clipped<'a>(segments: impl Iterator<Item = &'a StoredSegment>, budget: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for seg in segments {
        let line = format_segment_line(seg);
        used += line.chars().count() + 1;
        if used > budget {
            out.push_str("[More lines omitted]");
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    if out.is_empty() {
        "No matching transcript lines.".into()
    } else {
        out
    }
}

impl MeetingToolHost for Corpus {
    fn writes_allowed(&self) -> bool {
        false
    }
    fn revoke(&self) {
        self.active.store(false, Ordering::Release);
    }
    fn execute_tool(&self, name: &str, args: &Value) -> ToolCallResult {
        let query = args["query"].as_str().unwrap_or_default();
        let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 60) as usize;
        let reject = || ToolCallResult {
            ok: false,
            tool_name: name.into(),
            payload: json!({"error":"Report tool unavailable or invalid arguments."}),
        };
        if !self.active.load(Ordering::Acquire) {
            return reject();
        }
        let payload = match (name, &self.sources) {
            ("search_transcript", _) => json!({"text":self.search(query,limit)}),
            ("read_transcript", _) => {
                let (Some(a), Some(b)) = (args["start_s"].as_f64(), args["end_s"].as_f64()) else {
                    return reject();
                };
                let lines = self
                    .segments
                    .iter()
                    .filter(|s| (a.min(b)..=a.max(b)).contains(&s.start_s));
                json!({"text":clipped(lines,18_000)})
            }
            ("search_past_meetings", Some(s)) => {
                s.search_past_meetings(query, args["meeting_id"].as_str(), limit)
            }
            ("search_context_files", Some(s)) => {
                s.search_context_files(query, args["relative_path"].as_str(), limit)
            }
            _ => return reject(),
        };
        ToolCallResult {
            ok: true,
            tool_name: name.into(),
            payload,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_meeting_keeps_both_ends_and_only_authorized_reads_can_fill_the_gap() {
        let segments=(0..100).map(|i|serde_json::from_value(json!({
            "id":format!("sg_{i}"),"seq":i,"start_s":i,"end_s":i+1,
            "text":format!("{} {}","words ".repeat(128),if i==50 {"renewal price"} else {"discussion"}),
            "channel":"mic"
        })).unwrap()).collect();
        let corpus = Corpus::new(segments, None);
        let prompt = corpus.prompt(&MeetingState::new("m", "Budget"), "Commitments");
        assert!(
            prompt.contains("sg_0 ")
                && prompt.contains("sg_99 ")
                && prompt.contains("lines omitted")
        );
        assert!(!prompt.contains("renewal price"));
        assert!(!corpus.writes_allowed());
        assert!(!corpus.execute_tool("patch_state", &json!({})).ok);
        assert!(!corpus.execute_tool("search_past_meetings", &json!({})).ok);
        let args = json!({"query":"renewal price","limit":1});
        let hit = corpus.execute_tool("search_transcript", &args);
        assert!(hit.payload["text"].as_str().unwrap().contains("sg_50 "));
        let window = corpus.execute_tool("read_transcript", &json!({"start_s":51,"end_s":49}));
        let text = window.payload["text"].as_str().unwrap();
        assert!(text.contains("renewal price") && !text.contains("sg_52 "));
        corpus.revoke();
        assert!(!corpus.execute_tool("search_transcript", &args).ok);
    }
}
