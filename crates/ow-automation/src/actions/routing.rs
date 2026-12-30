//! Route by voice: lexical/phonetic candidate gate, payload span proposals,
//! injectable `VoiceRouteJudge` trait, and `VoiceRouter` (`services/actions/routing.py`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ow_core::{AppEvent, AppSettings, JobId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::catalog::{Action, ActionKind, agent_display_name};
use crate::actions::consent::{ActionConsentGate, ConsentDecision};
use crate::hooks::event_bus::EventBus;
use crate::hooks::webhooks::BoxFuture;

/// Default judge timeout for fast judgment models (1.5 s).
pub const ROUTE_TIMEOUT_SECS: f64 = 1.5;
/// Judge timeout when using a general text model (4.0 s).
pub const TEXT_MODEL_ROUTE_TIMEOUT_SECS: f64 = 4.0;
/// Minimum judge confidence required to route instead of pasting.
pub const ROUTE_CONFIDENCE: f64 = 0.5;
/// Option key representing "not for an action" / "none of these spans".
pub const ROUTE_NONE: &str = "none";

const MAX_LEAD_INS: usize = 4;
const MAX_LINK_WORDS: usize = 4;
const REQUEST_BUDGET_CHARS: usize = 20_000;
const STATE_HEAD_CHARS: usize = 1500;
const STATE_TAIL_CHARS: usize = 400;
const SPAN_HEAD_CHARS: usize = 200;
const SPAN_TAIL_CHARS: usize = 80;
const MAX_PAYLOAD_NAMES: usize = 12;

const FILLERS: &[&str] = &[
    "hey", "hi", "hello", "yo", "ok", "okay", "so", "um", "umm", "uh", "uhh", "uhm", "er", "erm",
    "ah", "oh", "hmm", "well", "please", "alright", "right", "now", "and", "like", "yeah", "yes",
];

const LEAD_INS: &[&str] = &[
    "ask", "tell", "send", "message", "ping", "use", "open", "start", "add", "put", "save", "post",
    "note", "have", "let", "lets", "can", "could", "would", "will", "you", "this", "that", "it",
    "to", "into", "for", "my", "a", "an", "new", "with", "via", "using", "in", "on", "hey",
    "please", "go", "and",
];

const NAME_TAILS: &[&str] = &[
    "session", "sessions", "chat", "app", "action", "hotkey", "hook", "webhook", "list", "window",
    "tab", "please",
];

const PHRASE_GOES_ON: &[&str] = &[
    "it",
    "its",
    "this",
    "that",
    "thats",
    "these",
    "those",
    "them",
    "him",
    "her",
    "me",
    "us",
    "so",
    "something",
    "anything",
    "everything",
    "nothing",
    "one",
    "all",
    "both",
    "each",
    "either",
    "some",
    "any",
    "more",
    "most",
    "less",
    "much",
    "many",
    "enough",
    "such",
    "other",
    "another",
    "else",
    "the",
    "a",
    "an",
    "my",
    "your",
    "our",
    "their",
    "his",
    "no",
    "every",
    "about",
    "with",
    "without",
    "for",
    "from",
    "in",
    "on",
    "at",
    "by",
    "to",
    "of",
    "into",
    "onto",
    "after",
    "before",
    "over",
    "under",
    "around",
    "through",
    "during",
    "like",
    "than",
    "as",
    "between",
    "against",
    "up",
    "down",
    "out",
    "off",
    "away",
    "back",
    "and",
    "or",
    "but",
    "if",
    "because",
    "then",
    "while",
    "unless",
    "until",
    "though",
    "although",
    "since",
    "whether",
    "well",
    "better",
    "right",
    "now",
    "later",
    "again",
    "too",
    "also",
    "just",
    "only",
    "even",
    "here",
    "there",
    "today",
    "tonight",
    "tomorrow",
    "first",
    "next",
    "already",
    "anyway",
    "instead",
    "together",
    "properly",
    "differently",
    "otherwise",
];

const LINK_EXTRA: &[&str] = &[
    "to", "that", "about", "can", "could", "would", "will", "you",
];

/// How voice routing was initiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteTrigger {
    /// Automatic check during normal dictation ("Also listen to normal dictations").
    Auto,
    /// Explicit Route by voice shortcut.
    Hotkey,
}

impl RouteTrigger {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hotkey => "hotkey",
        }
    }
}

#[derive(Debug, Clone)]
struct WordToken {
    norm: String,
    start: usize,
    end: usize,
    pause: bool,
    is_name: bool,
}

fn norm_word(raw: &str) -> String {
    raw.to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}' | '-' | '\u{2010}'))
        .collect()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '-' | '\u{2010}')
}

fn is_pause_char(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | ';' | ':' | '!' | '?' | '\u{2026}' | '\u{2014}' | '\u{2013}' | '-'
    )
}

fn is_sentence_end_char(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '\u{2026}')
}

fn written_as_name(raw: &str, sentence_start: bool) -> bool {
    let mut chars = raw.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let has_inner_upper = chars.any(char::is_uppercase);
    has_inner_upper || (!sentence_start && first.is_uppercase())
}

fn tokenize_words(text: &str) -> Vec<WordToken> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut chars = text.char_indices().peekable();

    while let Some(&(start, ch)) = chars.peek() {
        if !is_word_char(ch) {
            chars.next();
            continue;
        }
        let mut end = start + ch.len_utf8();
        chars.next();
        while let Some(&(idx, next_ch)) = chars.peek() {
            if is_word_char(next_ch) {
                end = idx + next_ch.len_utf8();
                chars.next();
            } else if is_joiner(next_ch) {
                let mut lookahead = chars.clone();
                lookahead.next();
                if let Some(&(_, after_joiner)) = lookahead.peek()
                    && is_word_char(after_joiner)
                {
                    chars.next();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        spans.push((start, end));
    }

    let mut tokens = Vec::with_capacity(spans.len());
    for (i, &(start, end)) in spans.iter().enumerate() {
        let slice = &text[start..end];
        let pause = if i + 1 == spans.len() {
            true
        } else {
            text[end..spans[i + 1].0].chars().any(is_pause_char)
        };
        let sentence_start = if i == 0 {
            true
        } else {
            text[spans[i - 1].1..start]
                .chars()
                .any(is_sentence_end_char)
        };
        tokens.push(WordToken {
            norm: norm_word(slice),
            start,
            end,
            pause,
            is_name: written_as_name(slice, sentence_start),
        });
    }
    tokens
}

fn skip_fillers(words: &[WordToken]) -> usize {
    let mut i = 0;
    while i < words.len() {
        if FILLERS.contains(&words[i].norm.as_str()) {
            i += 1;
            continue;
        }
        if i + 1 < words.len() && words[i].norm == "all" && words[i + 1].norm == "right" {
            i += 2;
            continue;
        }
        break;
    }
    i
}

/// Approximate phonetic signature matching OpenWhisper's `_sound` ("claude" == "cloud").
#[must_use]
pub fn phonetic_sound(word: &str) -> Option<(String, String, String, usize)> {
    let mut w = word
        .to_ascii_lowercase()
        .replace("ph", "f")
        .replace("ck", "k")
        .replace('x', "ks")
        .replace(['q', 'c'], "k")
        .replace('z', "s");

    let bytes = w.as_bytes();
    if bytes.len() > 3 && bytes.ends_with(b"e") && !is_vowel_y(bytes[bytes.len() - 2]) {
        w.pop();
    } else if bytes.len() > 4
        && bytes.ends_with(b"ed")
        && !matches!(bytes[bytes.len() - 3], b't' | b'd')
    {
        w.truncate(w.len() - 2);
        w.push('d');
    }

    let b = w.as_bytes();
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if is_vowel(b[i]) || (b[i] == b'y' && i > 0) {
            let mut j = i + 1;
            while j < b.len() && (is_vowel(b[j]) || matches!(b[j], b'w' | b'y')) {
                j += 1;
            }
            groups.push((i, j));
            i = j;
        } else {
            i += 1;
        }
    }
    let &(first, after) = groups.first()?;
    let nucleus = &w[first..after];
    let vowel = if nucleus.starts_with("ai")
        || nucleus.starts_with("ay")
        || nucleus.starts_with("ei")
        || nucleus.starts_with("ey")
    {
        "ay"
    } else if nucleus.starts_with("oi") || nucleus.starts_with("oy") {
        "oy"
    } else if nucleus.starts_with("oo")
        || nucleus.starts_with("ew")
        || nucleus.starts_with("eu")
        || nucleus.starts_with("ue")
        || nucleus.starts_with("ui")
        || nucleus.starts_with('u')
    {
        "u"
    } else if nucleus.starts_with('a') || nucleus.starts_with('o') {
        "o"
    } else if nucleus.starts_with('e') || nucleus.starts_with('i') || nucleus.starts_with('y') {
        "e"
    } else {
        nucleus
    };

    let mut tail = String::new();
    for ch in w[after..].chars() {
        if matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h' | 'w') || tail.ends_with(ch) {
            continue;
        }
        tail.push(ch);
    }

    Some((w[..first].to_owned(), vowel.to_owned(), tail, groups.len()))
}

const fn is_vowel(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u')
}

const fn is_vowel_y(b: u8) -> bool {
    matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')
}

/// Returns `true` when `heard` is `name` or a plausible ASR phonetic mishearing ("cloud" for "claude").
#[must_use]
pub fn words_sound_alike(heard: &str, name: &str) -> bool {
    if heard == name {
        return true;
    }
    if heard.len() < 4 || name.len() < 4 || heard.len().abs_diff(name.len()) > 2 {
        return false;
    }
    let Some(sound) = phonetic_sound(name) else {
        return false;
    };
    sound.0.len() + sound.2.len() >= 3 && phonetic_sound(heard).as_ref() == Some(&sound)
}

#[derive(Debug, Clone)]
struct NameVariant {
    words: Vec<String>,
    dropped: Vec<String>,
    after_lead_ins: bool,
    after_lead_ins_as_name: bool,
}

impl NameVariant {
    fn follows(&self, said: &[&str], heard: &[WordToken]) -> bool {
        if said.is_empty() || self.after_lead_ins {
            return true;
        }
        if !self.dropped.is_empty() {
            let mut pos = 0;
            let mut all_matched = true;
            for needed in &self.dropped {
                if let Some(rel) = said[pos..].iter().position(|w| *w == needed.as_str()) {
                    pos += rel + 1;
                } else {
                    all_matched = false;
                    break;
                }
            }
            if all_matched {
                return true;
            }
        }
        self.after_lead_ins_as_name && heard.iter().any(|w| w.is_name)
    }
}

fn name_variants(action: &Action) -> Vec<NameVariant> {
    let mut variants = Vec::new();
    let mut seen: HashSet<Vec<String>> = HashSet::new();

    let mut add = |form: Vec<String>,
                   dropped: Vec<String>,
                   after_lead_ins: bool,
                   after_lead_ins_as_name: bool| {
        if !form.is_empty() && seen.insert(form.clone()) {
            variants.push(NameVariant {
                words: form,
                dropped,
                after_lead_ins,
                after_lead_ins_as_name,
            });
        }
    };

    for phrase in std::iter::once(&action.name).chain(action.spoken_names.iter()) {
        let tokens = tokenize_words(phrase);
        let words: Vec<String> = tokens.iter().map(|t| t.norm.clone()).collect();
        if words.is_empty() {
            continue;
        }
        let typed_as_name: Vec<bool> = tokens.iter().map(|t| t.is_name).collect();
        let all_tails = words.iter().all(|w| NAME_TAILS.contains(&w.as_str()));
        add(words.clone(), Vec::new(), !all_tails, false);

        let mut core = 0;
        while core + 1 < words.len() && LEAD_INS.contains(&words[core].as_str()) {
            core += 1;
        }
        for start in [0, core] {
            let mut end = words.len();
            while end - start > 1 && NAME_TAILS.contains(&words[end - 1].as_str()) {
                end -= 1;
            }
            for stop in [words.len(), end] {
                let form = words[start..stop].to_vec();
                let total_len: usize = form.iter().map(String::len).sum();
                if total_len >= 3 {
                    let any_name = typed_as_name[start..stop].iter().any(|&b| b);
                    let not_all_tails = !form.iter().all(|w| NAME_TAILS.contains(&w.as_str()));
                    add(form, words[..start].to_vec(), any_name, not_all_tails);
                }
            }
        }
    }

    variants
}

fn match_len(words: &[WordToken], at: usize, variant: &[String]) -> usize {
    let target: String = variant.iter().map(String::as_str).collect();
    let mut joined = String::new();
    for k in at..words.len() {
        joined.push_str(&words[k].norm);
        if joined == target {
            if k - at + 1 > variant.len()
                && !words[k].pause
                && k + 1 < words.len()
                && PHRASE_GOES_ON.contains(&words[k + 1].norm.as_str())
            {
                break;
            }
            return k - at + 1;
        }
        if !target.starts_with(&joined) {
            break;
        }
    }
    let n = variant.len();
    if at + n <= words.len() && (0..n).all(|i| words_sound_alike(&words[at + i].norm, &variant[i]))
    {
        return n;
    }
    0
}

/// A match found by the lexical/phonetic routing gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateMatch {
    pub action_id: String,
    pub first: usize,
    pub name_start: usize,
    pub name_end: usize,
    pub leading: bool,
}

fn leading_match(words: &[WordToken], variants: &[NameVariant]) -> Option<(usize, usize, usize)> {
    let start = skip_fillers(words);
    for skip in 0..=MAX_LEAD_INS {
        let at = start + skip;
        if at >= words.len() || (skip > 0 && !LEAD_INS.contains(&words[at - 1].norm.as_str())) {
            return None;
        }
        let said: Vec<&str> = words[start..at].iter().map(|w| w.norm.as_str()).collect();
        let mut best = 0;
        for variant in variants {
            let n = match_len(words, at, &variant.words);
            if n > best && variant.follows(&said, &words[at..at + n]) {
                best = n;
            }
        }
        if best > 0 {
            return Some((start, at, at + best));
        }
    }
    None
}

fn polite_tail_count(words: &[WordToken]) -> usize {
    if words.is_empty() {
        return 0;
    }
    let last = words[words.len() - 1].norm.as_str();
    if matches!(last, "please" | "thanks") {
        return 1;
    }
    if words.len() >= 2 && words[words.len() - 2].norm == "thank" && last == "you" {
        return 2;
    }
    0
}

fn trailing_match(words: &[WordToken], variants: &[NameVariant]) -> Option<(usize, usize, usize)> {
    let end = words.len().saturating_sub(polite_tail_count(words));
    for variant in variants {
        let lower = end.saturating_sub(variant.words.len() + 2);
        for at in lower..end {
            if at == 0 || match_len(words, at, &variant.words) != end - at {
                continue;
            }
            let mut first = at;
            while first > 0
                && at - first < MAX_LEAD_INS
                && LEAD_INS.contains(&words[first - 1].norm.as_str())
            {
                first -= 1;
            }
            if first < at {
                let said: Vec<&str> = words[first..at].iter().map(|w| w.norm.as_str()).collect();
                if !variant.follows(&said, &words[at..end]) {
                    first = at;
                }
            }
            if first == 0 || (first == at && !words[at - 1].pause) {
                continue;
            }
            return Some((first, at, end));
        }
    }
    None
}

/// Determine which actions `text` lexically or phonetically addresses.
#[must_use]
pub fn gate(text: &str, actions: &[Action], trigger: RouteTrigger) -> Vec<GateMatch> {
    let words = tokenize_words(text);
    if words.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for action in actions {
        let variants = name_variants(action);
        if let Some((first, name_start, name_end)) = leading_match(&words, &variants) {
            matches.push(GateMatch {
                action_id: action.id.clone(),
                first,
                name_start,
                name_end,
                leading: true,
            });
            continue;
        }
        if trigger == RouteTrigger::Hotkey
            && let Some((first, name_start, name_end)) = trailing_match(&words, &variants)
        {
            matches.push(GateMatch {
                action_id: action.id.clone(),
                first,
                name_start,
                name_end,
                leading: false,
            });
        }
    }
    let order: HashMap<&str, usize> = actions
        .iter()
        .enumerate()
        .map(|(idx, a)| (a.id.as_str(), idx))
        .collect();
    matches.sort_by_key(|m| {
        (
            !m.leading,
            std::cmp::Reverse(m.name_end.saturating_sub(m.first)),
            order
                .get(m.action_id.as_str())
                .copied()
                .unwrap_or(usize::MAX),
        )
    });
    matches
}

fn trim_leading_junk(s: &str) -> &str {
    s.trim_start_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | '.' | ';' | ':' | '!' | '?' | '-' | '\u{2013}' | '\u{2014}'
            )
    })
}

fn trim_trailing_junk(s: &str) -> &str {
    s.trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-' | '\u{2013}' | '\u{2014}')
    })
}

fn strip_polite_end(span: &str) -> String {
    let trimmed = span.trim_end();
    let punct_start = trimmed
        .rfind(|c: char| !matches!(c, '.' | '!' | '?'))
        .map(|idx| idx + trimmed[idx..].chars().next().map_or(0, char::len_utf8))
        .unwrap_or(0);
    let body = &trimmed[..punct_start];
    let punct = &trimmed[punct_start..];
    let body_lower = body.to_lowercase();
    for suffix in ["thank you", "please", "thanks"] {
        if let Some(prefix) = body_lower.strip_suffix(suffix) {
            let cut = prefix.len();
            if cut == 0
                || !body[..cut]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric)
            {
                let candidate = format!("{}{}", trim_trailing_junk(&body[..cut]), punct);
                if !tokenize_words(&candidate).is_empty() {
                    return candidate;
                }
            }
        }
    }
    span.to_owned()
}

fn is_link_word(word: &str) -> bool {
    FILLERS.contains(&word) || LINK_EXTRA.contains(&word)
}

fn propose_spans(text: &str, words: &[WordToken], matches: &[GateMatch]) -> Vec<String> {
    let mut spans: Vec<String> = Vec::new();
    let mut add = |candidate: &str| {
        let s = candidate.trim();
        if !tokenize_words(s).is_empty() && !spans.iter().any(|existing| existing == s) {
            spans.push(s.to_owned());
        }
    };

    for m in matches {
        if m.leading {
            if m.name_end >= words.len() {
                continue;
            }
            let after = trim_leading_junk(&text[words[m.name_end - 1].end..]).trim_end();
            let mut linked = m.name_end;
            while linked + 1 < words.len()
                && linked - m.name_end < MAX_LINK_WORDS
                && is_link_word(&words[linked].norm)
            {
                linked += 1;
            }
            let unlinked = if linked > m.name_end {
                text[words[linked].start..].trim_end()
            } else {
                after
            };
            add(after);
            add(unlinked);
            add(&strip_polite_end(after));
            add(&strip_polite_end(unlinked));
        } else {
            let before = trim_trailing_junk(&text[..words[m.first].start]);
            add(before);
        }
    }
    add(text.trim());
    spans
}

fn clip_text(text: &str, head: usize, tail: usize) -> String {
    let count = text.chars().count();
    if count <= head + tail + 3 {
        return text.to_owned();
    }
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start} \u{2026} {end}")
}

fn sentence_start(span: &str) -> String {
    let mut chars = span.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let second = chars.clone().next();
    if first.is_lowercase() && !second.is_some_and(char::is_uppercase) {
        let mut out = first.to_uppercase().to_string();
        out.push_str(chars.as_str());
        out
    } else {
        span.to_owned()
    }
}

fn kind_phrase(action: &Action) -> String {
    match action.kind {
        ActionKind::InstalledAgent => {
            let agent = agent_display_name(&action.param_str("agent"));
            if action.param_str("mode") == "ask" {
                format!("Asks {agent} the words as a question and shows the answer.")
            } else {
                format!("Starts a {agent} session with the words as the task.")
            }
        }
        ActionKind::OpenUrl => {
            "Opens an app or website with the words filled in, ready for the user to send."
                .to_owned()
        }
        ActionKind::ClaudeChannel => {
            "Sends the words into a running Claude Code session.".to_owned()
        }
        ActionKind::Webhook => "Sends the words to a web service.".to_owned(),
        ActionKind::RunProgram => "Runs a program on this computer with the words.".to_owned(),
        ActionKind::CopyOnly => "Copies the words without pasting them.".to_owned(),
        ActionKind::Scripts => "Sends the words to the user's own scripts.".to_owned(),
    }
}

/// Answer to one choice question returned by a [`VoiceRouteJudge`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceAnswer {
    pub choice: String,
    pub confidence: f64,
    #[serde(default)]
    pub probabilities: BTreeMap<String, f64>,
}

/// Combined judge answers for the `route` and optional `payload` questions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeAnswers {
    pub route: Option<ChoiceAnswer>,
    pub payload: Option<ChoiceAnswer>,
}

/// Parsed judgment before applying [`ROUTE_CONFIDENCE`].
#[derive(Debug, Clone, PartialEq)]
pub struct Judgment {
    pub action_id: Option<String>,
    pub confidence: f64,
    pub probability: f64,
    pub payload: String,
}

/// Built routing request passed to a [`VoiceRouteJudge`].
#[derive(Debug, Clone)]
pub struct RoutePlan {
    pub text: String,
    pub trigger: RouteTrigger,
    pub candidates: Vec<String>,
    pub matched: Vec<String>,
    pub state: Value,
    pub questions: Value,
    pub spans: BTreeMap<String, String>,
}

impl RoutePlan {
    /// Build a routing plan from `text`, `trigger`, and enabled `actions`.
    /// Returns `None` when nothing should be sent to the judge.
    #[must_use]
    pub fn build(text: &str, trigger: RouteTrigger, actions: &[Action]) -> Option<Self> {
        let trimmed = text.trim();
        let words = tokenize_words(trimmed);
        if words.is_empty() || actions.is_empty() {
            return None;
        }
        let matches = gate(trimmed, actions, trigger);
        if trigger == RouteTrigger::Auto && matches.is_empty() {
            return None;
        }

        let by_id: HashMap<&str, &Action> = actions.iter().map(|a| (a.id.as_str(), a)).collect();
        let mut matched = Vec::new();
        for m in &matches {
            if !matched.contains(&m.action_id) {
                matched.push(m.action_id.clone());
            }
        }
        let candidates = if trigger == RouteTrigger::Auto {
            matched.clone()
        } else {
            let mut all = matched.clone();
            for a in actions {
                if !all.contains(&a.id) {
                    all.push(a.id.clone());
                }
            }
            all
        };

        let spans_list = propose_spans(trimmed, &words, &matches);
        let mut span_options = BTreeMap::new();
        for span in spans_list {
            let clipped = clip_text(&span, SPAN_HEAD_CHARS, SPAN_TAIL_CHARS);
            span_options.entry(clipped).or_insert(span);
        }

        let state = json!({
            "dictation": clip_text(trimmed, STATE_HEAD_CHARS, STATE_TAIL_CHARS)
        });

        let instructions = match trigger {
            RouteTrigger::Auto => {
                "`dictation` starts with the name of one of the user's saved actions (speech \
                 recognition may mishear a name, such as \"cloud\" for \"Claude\"). Is the user \
                 speaking to that action, the way you address an assistant (\"Claude, ...\", \
                 \"ask Claude to ...\", \"todo: ...\"), to give it a request? Choose the action. \
                 Choose none when the name is the subject or object of an ordinary sentence \
                 meant to be typed, such as \"Claude said ...\" or \"I asked Claude ...\"."
            }
            RouteTrigger::Hotkey => {
                "The user recorded `dictation` with a shortcut that sends the words to one \
                 of their saved actions. Which action is it meant for? Usually the user says \
                 the action's name or a spoken name (speech recognition may mishear a name, \
                 such as \"cloud\" for \"Claude\"); otherwise choose the action whose purpose \
                 clearly fits the request. Choose none when no action fits."
            }
        };

        let none_criteria = match trigger {
            RouteTrigger::Auto => json!({
                "what": "Ordinary dictation to type where the cursor is.",
                "includes": "Sentences in which an action's name is just a word, such as \"Claude said the build is green.\""
            }),
            RouteTrigger::Hotkey => json!({
                "what": "No action fits: ordinary dictation, or a request none of the actions handles.",
                "includes": "Sentences that only mention an action's name or talk about it."
            }),
        };

        let mut final_questions = Value::Null;
        for (purpose_chars, max_spoken) in [(300usize, 8usize), (160, 4), (80, 2), (0, 0)] {
            let mut criteria = serde_json::Map::new();
            for cid in &candidates {
                if let Some(action) = by_id.get(cid.as_str()) {
                    let mut entry = serde_json::Map::new();
                    entry.insert("name".to_owned(), json!(action.name));
                    if max_spoken > 0 && !action.spoken_names.is_empty() {
                        let subset: Vec<&String> =
                            action.spoken_names.iter().take(max_spoken).collect();
                        entry.insert("spoken_names".to_owned(), json!(subset));
                    }
                    if purpose_chars > 0 && !action.description.is_empty() {
                        let desc: String = action.description.chars().take(purpose_chars).collect();
                        entry.insert("purpose".to_owned(), json!(desc));
                    }
                    entry.insert("does".to_owned(), json!(kind_phrase(action)));
                    criteria.insert(cid.clone(), Value::Object(entry));
                }
            }
            criteria.insert(ROUTE_NONE.to_owned(), none_criteria.clone());

            let mut questions = serde_json::Map::new();
            questions.insert(
                "route".to_owned(),
                json!({
                    "type": "choice",
                    "instructions": instructions,
                    "criteria": Value::Object(criteria),
                }),
            );
            if span_options.len() > 1 {
                let mut payload_criteria = serde_json::Map::new();
                for opt in span_options.keys() {
                    payload_criteria.insert(opt.clone(), Value::Null);
                }
                payload_criteria.insert(
                    ROUTE_NONE.to_owned(),
                    json!("None of these; use the whole dictation as said."),
                );
                let mut names = Vec::new();
                for cid in &matched {
                    if let Some(action) = by_id.get(cid.as_str()) {
                        for n in std::iter::once(&action.name).chain(action.spoken_names.iter()) {
                            if !names.contains(n) && names.len() < MAX_PAYLOAD_NAMES {
                                names.push(n.clone());
                            }
                        }
                    }
                }
                questions.insert(
                    "payload".to_owned(),
                    json!({
                        "type": "choice",
                        "instructions": {
                            "question": "Which option is the part of `dictation` meant for the action: the request itself, without the words at its start or end that only name or address the action?",
                            "action_names": names,
                            "addressing": "an action name, with words such as \"hey\", \"ask\", \"tell\", \"send this to\" or \"add it to my\""
                        },
                        "criteria": Value::Object(payload_criteria),
                    }),
                );
            }
            let wrapped = Value::Object(questions);
            let encoded_len = serde_json::to_string(&json!({
                "state": &state,
                "questions": &wrapped,
            }))
            .map(|s| s.len())
            .unwrap_or(usize::MAX);
            final_questions = wrapped;
            if encoded_len <= REQUEST_BUDGET_CHARS {
                break;
            }
        }

        let has_payload = final_questions.get("payload").is_some();
        Some(Self {
            text: trimmed.to_owned(),
            trigger,
            candidates,
            matched,
            state,
            questions: final_questions,
            spans: if has_payload {
                span_options
            } else {
                BTreeMap::new()
            },
        })
    }

    /// Interpret judge answers into a [`Judgment`].
    #[must_use]
    pub fn read_answers(&self, answers: &JudgeAnswers) -> Option<Judgment> {
        let route = answers.route.as_ref()?;
        if route.choice != ROUTE_NONE && !self.candidates.iter().any(|c| c == &route.choice) {
            return None;
        }
        let confidence = route.confidence;
        let probability = route
            .probabilities
            .get(&route.choice)
            .copied()
            .unwrap_or(confidence);
        let payload = self.resolve_payload(answers.payload.as_ref());
        Some(Judgment {
            action_id: if route.choice == ROUTE_NONE {
                None
            } else {
                Some(route.choice.clone())
            },
            confidence,
            probability,
            payload,
        })
    }

    fn resolve_payload(&self, answer: Option<&ChoiceAnswer>) -> String {
        let full = self.text.trim();
        let Some(ans) = answer else {
            return full.to_owned();
        };
        if self.spans.is_empty() {
            return full.to_owned();
        }
        let chosen = if !ans.probabilities.is_empty() {
            let mut weights: HashMap<&str, f64> = HashMap::new();
            for (opt, &prob) in &ans.probabilities {
                let span = if opt == ROUTE_NONE {
                    full
                } else {
                    self.spans.get(opt).map(String::as_str).unwrap_or(full)
                };
                *weights.entry(span).or_insert(0.0) += prob;
            }
            weights
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(s, _)| s)
                .unwrap_or(full)
        } else {
            self.spans
                .get(&ans.choice)
                .map(String::as_str)
                .unwrap_or(full)
        };
        if chosen == full {
            full.to_owned()
        } else {
            sentence_start(chosen)
        }
    }
}

/// Failure category when a judge could not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingFailure {
    Timeout,
    Unreachable,
    ConsentDeclined,
}

/// Final routing outcome returned by [`VoiceRouter::decide`].
#[derive(Debug, Clone, PartialEq)]
pub struct RouteDecision {
    pub action_id: Option<String>,
    pub payload: String,
    pub confidence: f64,
    pub failure: Option<RoutingFailure>,
}

/// Readiness status shown in Settings > Actions > Route by voice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct RoutingStatus {
    pub enabled: bool,
    pub ready: bool,
    pub message: String,
    pub fix: Option<String>,
}

/// Compute user-facing routing readiness status from settings.
#[must_use]
pub fn routing_status(
    settings: &AppSettings,
    judge_ready: bool,
    has_route_shortcut: bool,
) -> RoutingStatus {
    let has_enabled_action = crate::actions::catalog::load_actions(settings)
        .iter()
        .any(|a| a.enabled);
    desktop_routing_status(
        settings.automation.voice_routing_enabled,
        judge_ready,
        has_enabled_action,
        has_route_shortcut,
        settings.automation.voice_routing_confirm_on_dictation,
    )
}

/// The desktop can also route to legacy actions stored outside the settings catalog.
/// The legacy Python auto-routing setting cannot opt into desktop prompts.
#[must_use]
pub fn desktop_routing_status(
    enabled: bool,
    judge_ready: bool,
    has_enabled_action: bool,
    has_route_shortcut: bool,
    ask_on_name: bool,
) -> RoutingStatus {
    let mut status = explicit_routing_status(
        enabled,
        judge_ready,
        has_enabled_action,
        has_route_shortcut || ask_on_name,
    );
    if ask_on_name && status.ready {
        status.message =
            "Say an action’s name first. You’ll review each match before sending it to the judge."
                .into();
    }
    status
}

/// Shortcut-only mode is the default.
#[must_use]
pub fn explicit_routing_status(
    enabled: bool,
    judge_ready: bool,
    has_enabled_action: bool,
    has_route_shortcut: bool,
) -> RoutingStatus {
    if !enabled {
        return RoutingStatus {
            enabled: false,
            ready: false,
            message: "Route by voice is off.".to_owned(),
            fix: None,
        };
    }
    if !judge_ready {
        return RoutingStatus {
            enabled: true,
            ready: false,
            message: "Set up Fast judgments to use Route by voice.".to_owned(),
            fix: Some("fast_judgments".to_owned()),
        };
    }
    if !has_enabled_action {
        return RoutingStatus {
            enabled: true,
            ready: false,
            message: "Turn on or add an action to route to.".to_owned(),
            fix: Some("actions".to_owned()),
        };
    }
    if !has_route_shortcut {
        return RoutingStatus {
            enabled: true,
            ready: false,
            message: "Set a Route by voice shortcut.".to_owned(),
            fix: Some("trigger".to_owned()),
        };
    }
    RoutingStatus {
        enabled: true,
        ready: true,
        message: "Only the Route by voice shortcut sends words to the judge.".to_owned(),
        fix: None,
    }
}

/// Object-safe injectable judge interface for Route by voice (decoupled from `ow-ai`).
pub trait VoiceRouteJudge: Send + Sync {
    /// Human-readable destination label shown in consent prompts (e.g. `"TypeSafe (local)"`).
    fn destination_label(&self) -> String;

    /// Ask the judge to answer the `route` and optional `payload` questions within `timeout`.
    fn judge<'a>(
        &'a self,
        plan: &'a RoutePlan,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<JudgeAnswers, RoutingFailure>>;
}

/// Deterministic fake [`VoiceRouteJudge`] for unit tests.
#[derive(Clone)]
pub struct FakeVoiceRouteJudge {
    label: String,
    result: Arc<Mutex<Result<JudgeAnswers, RoutingFailure>>>,
    calls: Arc<Mutex<Vec<RoutePlan>>>,
}

impl FakeVoiceRouteJudge {
    #[must_use]
    pub fn returning_action(
        action_id: impl Into<String>,
        confidence: f64,
        payload_choice: Option<String>,
    ) -> Self {
        let aid = action_id.into();
        let answers = JudgeAnswers {
            route: Some(ChoiceAnswer {
                choice: aid,
                confidence,
                probabilities: BTreeMap::new(),
            }),
            payload: payload_choice.map(|choice| ChoiceAnswer {
                choice,
                confidence: 0.9,
                probabilities: BTreeMap::new(),
            }),
        };
        Self {
            label: "FakeJudge (local)".to_owned(),
            result: Arc::new(Mutex::new(Ok(answers))),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[must_use]
    pub fn failing(failure: RoutingFailure) -> Self {
        Self {
            label: "FakeJudge (local)".to_owned(),
            result: Arc::new(Mutex::new(Err(failure))),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[must_use]
    pub fn recorded_plans(&self) -> Vec<RoutePlan> {
        self.calls.lock().expect("fake judge calls").clone()
    }
}

impl VoiceRouteJudge for FakeVoiceRouteJudge {
    fn destination_label(&self) -> String {
        self.label.clone()
    }

    fn judge<'a>(
        &'a self,
        plan: &'a RoutePlan,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<JudgeAnswers, RoutingFailure>> {
        self.calls
            .lock()
            .expect("fake judge calls")
            .push(plan.clone());
        let outcome = self.result.lock().expect("fake judge result").clone();
        Box::pin(async move { outcome })
    }
}

/// Orchestrates lexical gating, consent verification, judge execution, and `route.decided` events.
pub struct VoiceRouter {
    judge: Arc<dyn VoiceRouteJudge>,
    consent: Arc<dyn ActionConsentGate>,
    bus: EventBus,
    timeout: Duration,
}

impl VoiceRouter {
    #[must_use]
    pub fn new(
        judge: Arc<dyn VoiceRouteJudge>,
        consent: Arc<dyn ActionConsentGate>,
        bus: EventBus,
    ) -> Self {
        Self {
            judge,
            consent,
            bus,
            timeout: Duration::from_secs_f64(ROUTE_TIMEOUT_SECS),
        }
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Decide whether `text` routes to one of `actions`, enforcing `a19-explicit-routing`
    /// consent rules and publishing `AppEvent::RouteDecided`.
    pub async fn decide(
        &self,
        job_id: &JobId,
        text: &str,
        trigger: RouteTrigger,
        actions: &[Action],
    ) -> Option<RouteDecision> {
        // Difference `a19-explicit-routing`: only explicit Route by voice shortcut routes
        // unless the consent gate explicitly allows auto-routing on plain dictation.
        if trigger == RouteTrigger::Auto && !self.consent.allow_auto_routing() {
            return None;
        }
        let enabled: Vec<Action> = actions.iter().filter(|a| a.enabled).cloned().collect();
        let plan = RoutePlan::build(text, trigger, &enabled)?;

        let dest = self.judge.destination_label();
        if let ConsentDecision::Declined(_) = self.consent.confirm_route_judgment(&dest, &plan) {
            return Some(RouteDecision {
                action_id: None,
                payload: String::new(),
                confidence: 0.0,
                failure: Some(RoutingFailure::ConsentDeclined),
            });
        }

        let answers =
            match tokio::time::timeout(self.timeout, self.judge.judge(&plan, self.timeout)).await {
                Ok(Ok(ans)) => ans,
                Ok(Err(failure)) => {
                    self.publish_decided(job_id, None, None, true);
                    return Some(RouteDecision {
                        action_id: None,
                        payload: String::new(),
                        confidence: 0.0,
                        failure: Some(failure),
                    });
                }
                Err(_) => {
                    self.publish_decided(job_id, None, None, true);
                    return Some(RouteDecision {
                        action_id: None,
                        payload: String::new(),
                        confidence: 0.0,
                        failure: Some(RoutingFailure::Timeout),
                    });
                }
            };

        let Some(judgment) = plan.read_answers(&answers) else {
            self.publish_decided(job_id, None, None, true);
            return Some(RouteDecision {
                action_id: None,
                payload: String::new(),
                confidence: 0.0,
                failure: Some(RoutingFailure::Unreachable),
            });
        };

        if let Some(action_id) = judgment.action_id
            && judgment.confidence >= ROUTE_CONFIDENCE
        {
            self.publish_decided(
                job_id,
                Some(action_id.clone()),
                Some(judgment.confidence),
                false,
            );
            return Some(RouteDecision {
                action_id: Some(action_id),
                payload: judgment.payload,
                confidence: judgment.confidence,
                failure: None,
            });
        }

        self.publish_decided(job_id, None, Some(judgment.confidence), true);
        None
    }

    fn publish_decided(
        &self,
        job_id: &JobId,
        action_id: Option<String>,
        confidence: Option<f64>,
        fallback: bool,
    ) {
        self.bus.publish_app_event(AppEvent::RouteDecided {
            job_id: job_id.clone(),
            action_id,
            confidence,
            fallback,
        });
    }
}
