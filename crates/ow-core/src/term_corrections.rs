//! The same transcript edits apply in a live meeting and to searches of saved speech.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub fn has_valid_term_boundaries(text: &str, start: usize, end: usize, term: &str) -> bool {
    let starts_word = term.chars().next().is_some_and(is_word_char);
    let ends_word = term.chars().last().is_some_and(is_word_char);
    if starts_word
        && let Some(prev) = text[..start].chars().next_back()
        && is_word_char(prev)
    {
        return false;
    }
    if ends_word
        && let Some(next) = text[end..].chars().next()
        && is_word_char(next)
    {
        return false;
    }
    true
}

/// Single-pass, longest-match-first, case-insensitive term replacement with smart word boundaries
/// (`meeting.corrections.py` `correct_text`):
/// - Does NOT chain replacements (`a -> b`, `b -> c` on `"a b"` yields `"b c"`, not `"c c"`).
/// - Prefers longer terms (`"open whisper"` over `"whisper"`).
/// - Applies word boundaries ONLY on ends of a term that are word characters, so non-word terms
///   like `"c++"` and `"(fast)"` match cleanly while `"entropic"` skips `"entropically"` / `"un_entropic"`.
#[must_use]
pub fn correct_text_simultaneous(text: &str, rules: &[(String, String)]) -> String {
    if text.is_empty() || rules.is_empty() {
        return text.to_owned();
    }
    TermCorrections::new(rules).apply(text)
}

/// Compile a meeting's terms once when reading many transcript segments.
#[derive(Default)]
pub struct TermCorrections {
    ordered: Vec<(String, String)>,
    matcher: Option<regex::Regex>,
}

impl TermCorrections {
    #[must_use]
    pub fn new(rules: &[(String, String)]) -> Self {
        // Deduplicate case-insensitively (last rule wins per Python dict semantics), drop blanks.
        let mut ordered: Vec<(String, String)> = Vec::new();
        for (heard, repl) in rules {
            let h = heard.trim();
            let r = repl.trim();
            if h.is_empty() || r.is_empty() {
                continue;
            }
            let key = h.to_lowercase();
            if let Some(pos) = ordered.iter().position(|(k, _)| *k == key) {
                ordered[pos].1 = r.to_owned();
            } else {
                ordered.push((key, r.to_owned()));
            }
        }
        if ordered.is_empty() {
            return Self::default();
        }
        // Sort by descending character length so multi-word phrases win over substrings.
        ordered.sort_by_key(|a| std::cmp::Reverse(a.0.chars().count()));

        // Build combined alternation to scan left-to-right in one pass.
        let combined_pat = format!(
            "(?i){}",
            ordered
                .iter()
                .map(|(term, _)| regex::escape(term))
                .collect::<Vec<_>>()
                .join("|")
        );
        Self {
            ordered,
            matcher: regex::Regex::new(&combined_pat).ok(),
        }
    }

    #[must_use]
    pub fn apply(&self, text: &str) -> String {
        let Some(combined) = &self.matcher else {
            return text.to_owned();
        };

        let mut out = String::with_capacity(text.len());
        let mut cursor = 0usize;
        let mut search_from = 0usize;
        while search_from < text.len() {
            let Some(m) = combined.find_at(text, search_from) else {
                break;
            };
            let matched = text[m.start()..m.end()].to_lowercase();
            // Find the first (longest) rule that matches this exact slice and passes boundary checks.
            let found = self.ordered.iter().find(|(term, _)| {
                matched == *term && has_valid_term_boundaries(text, m.start(), m.end(), term)
            });
            if let Some((_, repl)) = found {
                out.push_str(&text[cursor..m.start()]);
                out.push_str(repl);
                cursor = m.end();
                search_from = m.end();
            } else {
                // Advance by one Unicode char from match start so an overlapping valid match isn't missed.
                let step = text[m.start()..].chars().next().map_or(1, char::len_utf8);
                search_from = m.start() + step;
            }
        }
        out.push_str(&text[cursor..]);
        out
    }
}

/// Compute OpenWhisper's canonical FNV-1a 64-bit segment text fingerprint (`fnv1a64:<16 hex>`).
#[must_use]
pub fn segment_fingerprint(text: &str) -> String {
    let mut value: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in text.as_bytes() {
        value = (value ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3);
    }
    format!("fnv1a64:{value:016x}")
}

/// Returns `true` when `fp` matches `fnv1a64:` followed by exactly 16 lowercase hex digits.
#[must_use]
pub fn valid_segment_fingerprint(fp: &str) -> bool {
    let Some(hex) = fp.strip_prefix("fnv1a64:") else {
        return false;
    };
    hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// One-occurrence segment correction rule verified by `base_fingerprint` (`meeting.corrections.py`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceRule {
    pub selected_text: String,
    pub replacement: String,
    pub occurrence_index: usize,
    pub base_fingerprint: String,
}

/// Reversible edits affect what readers see, leaving the stored speech intact.
/// A scoped edit follows its evidence segment only while the exact base matches.
#[derive(Default)]
pub struct TranscriptCorrections {
    terms: TermCorrections,
    scoped: HashMap<String, Vec<OccurrenceRule>>,
}

/// Only attributed human edits and the explicit voice command may influence
/// transcript spelling, recognition vocabulary or the assistant's guidance.
#[must_use]
pub fn guidance_author(author: &str, id: Option<&str>, data: &Value) -> bool {
    matches!(author, "user" | "host" | "guest")
        || (author == "system"
            && id == Some("voice_command")
            && data["source"] == "voice_command"
            && data["command"] == "fix_transcript")
}

#[must_use]
pub fn correction_pair(data: &Value) -> Option<(&str, &str)> {
    let field = |key: &str| {
        data[key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty() && text.chars().count() <= 120)
    };
    Some((field("selected_text")?, field("replacement")?))
}

impl TranscriptCorrections {
    #[must_use]
    pub fn from_state(state: &Value) -> Self {
        let mut terms: Vec<_> = state["term_corrections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                Some((
                    r["heard"].as_str()?.to_owned(),
                    r["replacement"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let mut scoped: HashMap<String, Vec<OccurrenceRule>> = HashMap::new();
        for note in state["cards"]["user_notes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if note["status"] == "removed" {
                continue;
            }
            let data = &note["data"];
            if !guidance_author(
                note["author_type"].as_str().unwrap_or_default(),
                note["author_id"].as_str(),
                data,
            ) {
                continue;
            }
            let Some((source, replacement)) = correction_pair(data) else {
                continue;
            };
            if data["kind"] == "term_correction" {
                terms.push((source.into(), replacement.into()));
            } else if data["kind"] == "occurrence_correction"
                && let Some([Value::String(id)]) = note["evidence"].as_array().map(Vec::as_slice)
                && let Some(index) = data["occurrence_index"].as_u64().filter(|n| *n <= 1000)
                && let Some(fp) = data["base_fingerprint"]
                    .as_str()
                    .filter(|s| valid_segment_fingerprint(s))
            {
                scoped.entry(id.clone()).or_default().push(OccurrenceRule {
                    selected_text: source.into(),
                    replacement: replacement.into(),
                    occurrence_index: index as usize,
                    base_fingerprint: fp.into(),
                });
            }
        }
        Self {
            terms: TermCorrections::new(&terms),
            scoped,
        }
    }

    #[must_use]
    pub fn base(&self, text: &str) -> String {
        self.terms.apply(text)
    }

    pub fn project(&self, id: &str, text: &mut String) {
        if self.terms.matcher.is_some() {
            *text = self.base(text);
        }
        if let Some(rules) = self.scoped.get(id) {
            *text = apply_occurrences(std::mem::take(text), rules);
        }
    }

    /// Translate a DOM selection back to an occurrence in the term-corrected
    /// base. Refuse a stale display or a span already replaced by another note.
    #[must_use]
    pub fn anchor(
        &self,
        id: &str,
        raw: &str,
        selected: &str,
        display_start: u64,
        fingerprint: &str,
    ) -> Option<(usize, String)> {
        let mut displayed = raw.to_owned();
        self.project(id, &mut displayed);
        if segment_fingerprint(&displayed) != fingerprint || selected.is_empty() {
            return None;
        }
        let base = self.base(raw);
        let pattern = regex::Regex::new(&format!("(?i){}", regex::escape(selected))).ok()?;
        let edits = occurrence_spans(&base, self.scoped.get(id).map_or(&[], Vec::as_slice));
        for (index, found) in pattern
            .find_iter(&base)
            .filter(|m| has_valid_term_boundaries(&base, m.start(), m.end(), selected))
            .enumerate()
            .take(1001)
        {
            if edits
                .iter()
                .any(|(start, end, _)| *start < found.end() && *end > found.start())
            {
                continue;
            }
            let mut offset = base[..found.start()].encode_utf16().count();
            for (start, end, replacement) in &edits {
                if *end <= found.start() {
                    offset -= base[*start..*end].encode_utf16().count();
                    offset += replacement.encode_utf16().count();
                }
            }
            if offset as u64 == display_start {
                return Some((index, segment_fingerprint(&base)));
            }
        }
        None
    }
}

fn occurrence_spans(base: &str, scoped_rules: &[OccurrenceRule]) -> Vec<(usize, usize, String)> {
    if base.is_empty() || scoped_rules.is_empty() {
        return Vec::new();
    }
    let fp = segment_fingerprint(base);

    // Collect non-overlapping spans verified against `fp` (last rule for an identical span wins).
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for rule in scoped_rules {
        if rule.base_fingerprint != fp {
            continue;
        }
        let term = rule.selected_text.trim();
        let repl = rule.replacement.trim();
        if term.is_empty() || repl.is_empty() {
            continue;
        }
        let Ok(re) = regex::Regex::new(&format!("(?i){}", regex::escape(term))) else {
            continue;
        };
        let mut occ = 0usize;
        let mut search = 0usize;
        let mut target_span: Option<(usize, usize)> = None;
        while search < base.len() {
            let Some(m) = re.find_at(base, search) else {
                break;
            };
            if has_valid_term_boundaries(base, m.start(), m.end(), term) {
                if occ == rule.occurrence_index {
                    target_span = Some((m.start(), m.end()));
                    break;
                }
                occ += 1;
                search = m.end();
            } else {
                let step = base[m.start()..].chars().next().map_or(1, char::len_utf8);
                search = m.start() + step;
            }
        }
        let Some((s, e)) = target_span else {
            continue;
        };
        if let Some(pos) = edits.iter().position(|(es, ee, _)| *es == s && *ee == e) {
            edits[pos].2 = repl.to_owned();
        } else if !edits.iter().any(|(es, ee, _)| s < *ee && e > *es) {
            edits.push((s, e, repl.to_owned()));
        }
    }

    edits.sort_by_key(|(s, _, _)| *s);
    edits
}

#[must_use]
pub fn apply_occurrences(base: String, scoped_rules: &[OccurrenceRule]) -> String {
    let edits = occurrence_spans(&base, scoped_rules);
    if edits.is_empty() {
        return base;
    }
    let mut out = String::with_capacity(base.len());
    let mut cursor = 0usize;
    for (s, e, repl) in edits {
        out.push_str(&base[cursor..s]);
        out.push_str(&repl);
        cursor = e;
    }
    out.push_str(&base[cursor..]);
    out
}
