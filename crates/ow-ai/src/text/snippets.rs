//! Spoken-trigger snippets with placeholder-guarded AI cleanup and light Markdown rendering.
//!
//! Mirrors OpenWhisper's `services/snippets.py` and `fv_text::snippets` / `snippet_markdown`.
//! Snippet triggers and bodies are private user content and are never logged.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use ow_core::SnippetEntry;
use ow_core::domain::{
    MAX_SNIPPET_TEXT_CHARS, MAX_SNIPPET_TRIGGER_CHARS, MAX_SNIPPETS, MIN_SNIPPET_TRIGGER_CHARS,
};
use regex::Regex;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{AiError, AiResult};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnippetHints {
    pub note: String,
    pub duplicate: bool,
    pub characters: usize,
}

/// Preview without reading any snippet variables, including clipboard text.
#[must_use]
pub fn draft_hints(draft: &SnippetEntry, existing: &[SnippetEntry]) -> SnippetHints {
    SnippetHints {
        note: trigger_note(&draft.trigger, existing, &draft.id),
        duplicate: find_duplicate(&draft.trigger, existing, &draft.id).is_some(),
        characters: plain_text(draft).chars().count(),
    }
}

/// Expansion plan created before AI cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetPlan {
    /// Text sent to AI cleanup (triggers replaced with `[[S1]]`, `[[S2]]`, ...).
    pub text: String,
    /// Set when the whole utterance matched a single snippet trigger (skips AI cleanup).
    pub whole: Option<SnippetEntry>,
    /// Ordered `(placeholder_token, snippet)` pairs for inline occurrences.
    pub placeholders: Vec<(String, SnippetEntry)>,
}

/// Expanded text produced after AI cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetExpansion {
    /// Plain text representation (Markdown stripped for formatted snippets).
    pub plain: String,
    /// HTML fragment when any expanded snippet had `formatted == true`, else empty.
    pub html: String,
    /// `false` when AI cleanup dropped, duplicated, or invented a placeholder.
    pub ok: bool,
}

/// One snapshot of the local library for a cleanup pass. Only the plan's text and
/// placeholder guard may leave the process. Agent input starts from the spoken words.
pub struct PreparedText {
    pub plan: SnippetPlan,
    pub terms: Vec<ow_core::DictionaryEntry>,
    pub usage: PersonalizationUsage,
    spoken: String,
    snippets: Vec<SnippetEntry>,
    variables: Variables,
}

/// Usage counts are taken before any AI rewrite, variable expansion or
/// clipboard substitution. Keep the actual trigger and snippet private.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PersonalizationUsage {
    pub snippets: i64,
    pub snippet_words: i64,
    pub corrections: i64,
}

impl PersonalizationUsage {
    fn measure(plan: &SnippetPlan, spoken: &str, local: &str) -> Self {
        use ow_core::words::{count_words, words_edited};
        let mut result = Self {
            corrections: words_edited(spoken, local),
            ..Self::default()
        };
        for snippet in plan
            .whole
            .iter()
            .chain(plan.placeholders.iter().map(|(_, item)| item))
        {
            result.snippets += 1;
            result.snippet_words +=
                (count_words(&snippet.text) - count_words(&snippet.trigger)).max(0);
        }
        result
    }
}

impl PreparedText {
    pub fn new(
        spoken: &str,
        terms: Vec<ow_core::DictionaryEntry>,
        snippets: Vec<SnippetEntry>,
        replacements: impl Iterator<Item = (String, String)>,
    ) -> Self {
        let mut local = crate::text::dictionary::apply_replacements(spoken, &terms);
        for (from, to) in replacements {
            if !from.is_empty() && local.contains(&from) {
                local = local.replace(&from, &to);
            }
        }
        let plan = plan_expansion(&local, &snippets);
        Self {
            usage: PersonalizationUsage::measure(&plan, spoken, &local),
            plan,
            spoken: spoken.into(),
            variables: Variables::default(),
            terms,
            snippets,
        }
    }

    /// Read variables at most once for the matched triggers. Values stay out of cleanup prompts.
    pub fn bind_variables(
        &mut self,
        variables: impl FnOnce() -> HashMap<String, String>,
        clipboard_ids: HashSet<String>,
        read_clipboard: impl FnOnce() -> Option<String>,
    ) {
        let matches = self
            .plan
            .whole
            .iter()
            .chain(self.plan.placeholders.iter().map(|(_, s)| s));
        if !matches.clone().any(|s| s.text.contains("{{")) {
            return;
        }
        let mut values = variables();
        values.remove("clipboard");
        if matches
            .clone()
            .any(|s| clipboard_ids.contains(&s.id) && s.text.contains("{{clipboard}}"))
            && let Some(text) = read_clipboard()
            && !text.is_empty()
            && text.chars().count() <= MAX_SNIPPET_TEXT_CHARS
        {
            values.insert("clipboard".into(), text);
        }
        let mut refs = HashSet::new();
        for s in matches {
            for m in VARIABLE.captures_iter(&s.text) {
                if let Some(trigger) = m[1].strip_prefix("snippet:") {
                    refs.insert(trigger.to_owned());
                }
            }
        }
        for s in &self.snippets {
            if refs.contains(&s.trigger) && !s.text.contains("{{") {
                values.insert(format!("snippet:{}", s.trigger), plain_text(s));
            }
        }
        self.variables = Variables {
            values,
            clipboard_ids,
        };
    }

    #[must_use]
    pub fn agent_plan(&self) -> SnippetPlan {
        plan_expansion(&self.spoken, &self.snippets)
    }

    #[must_use]
    pub fn local(&self) -> SnippetExpansion {
        expand_bound(&self.plan.text, &self.plan, &self.variables)
    }

    /// Reject invalid AI results so the caller can use the exact local expansion.
    #[must_use]
    pub fn finish(
        &self,
        cleaned: &str,
        agent_plan: Option<&SnippetPlan>,
    ) -> Option<SnippetExpansion> {
        if cleaned.trim().is_empty() {
            return None;
        }
        let expanded = if let Some(plan) = agent_plan {
            expand_bound(
                &crate::text::dictionary::apply_replacements(cleaned, &self.terms),
                plan,
                &self.variables,
            )
        } else {
            expand_bound(cleaned, &self.plan, &self.variables)
        };
        expanded.ok.then_some(expanded)
    }
}

/// Serialize a [`SnippetEntry`] to settings JSON.
#[must_use]
pub fn snippet_to_json(snippet: &SnippetEntry) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(snippet.id.clone()));
    obj.insert("trigger".to_owned(), Value::String(snippet.trigger.clone()));
    obj.insert("text".to_owned(), Value::String(snippet.text.clone()));
    obj.insert("formatted".to_owned(), Value::Bool(snippet.formatted));
    Value::Object(obj)
}

/// Generate a fresh hex UUID snippet identifier.
#[must_use]
pub fn new_snippet_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Normalize text as snippet triggers are compared: casefolded words joined by single spaces,
/// keeping apostrophes and dots between letters (`don't`, `acme.com`, smart quote `’` -> `'`),
/// while hyphens and other punctuation separate words.
#[must_use]
pub fn normalize_trigger(text: &str) -> String {
    let tokens = tokenize_with_spans(text);
    tokens
        .into_iter()
        .map(|t| t.normalized)
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone)]
struct WordSpan {
    start: usize,
    end: usize,
    normalized: String,
}

fn tokenize_with_spans(text: &str) -> Vec<WordSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        if !chars[i].1.is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = chars[i].0;
        let mut word = String::new();
        let mut end = start + chars[i].1.len_utf8();

        while i < chars.len() {
            let (byte_idx, ch) = chars[i];
            if ch.is_alphanumeric() {
                for lc in ch.to_lowercase() {
                    word.push(lc);
                }
                end = byte_idx + ch.len_utf8();
                i += 1;
            } else if matches!(ch, '\'' | '’' | '.')
                && i + 1 < chars.len()
                && chars[i + 1].1.is_alphanumeric()
            {
                word.push(if ch == '’' { '\'' } else { ch });
                end = byte_idx + ch.len_utf8();
                i += 1;
            } else {
                break;
            }
        }
        if !word.is_empty() {
            tokens.push(WordSpan {
                start,
                end,
                normalized: word,
            });
        }
    }
    tokens
}

/// Load valid snippets from settings (`dictation_snippets`), skipping malformed rows,
/// duplicate IDs, and duplicate normalized triggers, capped at [`MAX_SNIPPETS`].
#[must_use]
pub fn load_snippets(settings: &Value) -> Vec<SnippetEntry> {
    let Some(arr) = settings.get("dictation_snippets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_triggers = HashSet::new();

    for item in arr {
        if out.len() >= MAX_SNIPPETS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        let Some(trigger_raw) = obj.get("trigger").and_then(Value::as_str) else {
            continue;
        };
        let Some(text) = obj.get("text").and_then(Value::as_str) else {
            continue;
        };
        let trigger = trigger_raw.trim();
        let norm = normalize_trigger(trigger);
        if id.is_empty()
            || norm.chars().count() < MIN_SNIPPET_TRIGGER_CHARS
            || trigger.chars().count() > MAX_SNIPPET_TRIGGER_CHARS
            || text.trim().is_empty()
            || text.chars().count() > MAX_SNIPPET_TEXT_CHARS
        {
            continue;
        }
        if !seen_ids.insert(id.to_owned()) || !seen_triggers.insert(norm) {
            continue;
        }
        let formatted = obj
            .get("formatted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(SnippetEntry {
            id: id.to_owned(),
            trigger: trigger.to_owned(),
            text: text.to_owned(),
            formatted,
        });
    }
    out
}

/// Return the snippet whose trigger matches `trigger` (normalized), ignoring `exclude_id`.
#[must_use]
pub fn find_duplicate(
    trigger: &str,
    snippets: &[SnippetEntry],
    exclude_id: &str,
) -> Option<SnippetEntry> {
    let norm = normalize_trigger(trigger);
    if norm.is_empty() {
        return None;
    }
    snippets
        .iter()
        .find(|s| s.id != exclude_id && normalize_trigger(&s.trigger) == norm)
        .cloned()
}

/// Return a short heads-up note about how `trigger` interacts with existing triggers, or `""`.
/// Priority order: duplicate -> substring/superstring overlap -> near-identical -> single common word.
#[must_use]
pub fn trigger_note(trigger: &str, snippets: &[SnippetEntry], exclude_id: &str) -> String {
    let norm = normalize_trigger(trigger);
    if norm.is_empty() {
        return String::new();
    }
    if let Some(dup) = find_duplicate(trigger, snippets, exclude_id) {
        return format!("Another snippet already uses \"{}\".", dup.trigger);
    }

    let words: Vec<&str> = norm.split(' ').collect();
    for other in snippets.iter().filter(|s| s.id != exclude_id) {
        let other_norm = normalize_trigger(&other.trigger);
        let other_words: Vec<&str> = other_norm.split(' ').collect();
        if contains_subslice(&other_words, &words) {
            return format!(
                "Saying \"{}\" will match first; this trigger is inside it.",
                other.trigger
            );
        }
        if contains_subslice(&words, &other_words) {
            return format!(
                "This trigger contains \"{}\"; the longer phrase will match first.",
                other.trigger
            );
        }
    }

    // Compare normalized text as Python does, after checking exact overlap.
    for other in snippets.iter().filter(|s| s.id != exclude_id) {
        let other_norm = normalize_trigger(&other.trigger);
        if similar_trigger(&norm, &other_norm) {
            return format!(
                "Very close to \"{}\"; speech recognition could confuse them.",
                other.trigger
            );
        }
    }

    if words.len() == 1 {
        return "A single everyday word may expand when you didn't mean to.".to_owned();
    }
    String::new()
}

fn contains_subslice(haystack: &[&str], needle: &[&str]) -> bool {
    if needle.is_empty() || needle.len() >= haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// SequenceMatcher's ratio for short triggers. Split at the longest common
/// contiguous block, choosing the earliest pair of offsets in a tie.
fn similar_trigger(a: &str, b: &str) -> bool {
    fn matched(a: &[char], b: &[char]) -> usize {
        let mut lengths = vec![0; b.len() + 1];
        let (mut length, mut left, mut right) = (0, 0, 0);
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate().rev() {
                let n = if x == y { lengths[j] + 1 } else { 0 };
                lengths[j + 1] = n;
                if n > length || (n == length && n != 0 && i + 1 - n == left && j + 1 - n < right) {
                    (length, left, right) = (n, i + 1 - n, j + 1 - n);
                }
            }
        }
        if length == 0 {
            return 0;
        }
        length
            + matched(&a[..left], &b[..right])
            + matched(&a[left + length..], &b[right + length..])
    }
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    200 * a.len().min(b.len()) >= 85 * (a.len() + b.len())
        && 200 * matched(&a, &b) >= 85 * (a.len() + b.len())
}

/// Validate a snippet before saving to settings.
pub fn validate_snippet(snippet: &SnippetEntry, settings: &Value) -> AiResult<()> {
    validate_in_library(snippet, &load_snippets(settings))
}

pub fn validate_in_library(snippet: &SnippetEntry, existing: &[SnippetEntry]) -> AiResult<()> {
    let trigger = snippet.trigger.trim();
    if trigger.is_empty() {
        return Err(AiError::Snippet("Add a trigger phrase to say.".to_owned()));
    }
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[S\d+\]\]").unwrap());
    if PLACEHOLDER.is_match(trigger) {
        return Err(AiError::Snippet(
            "Use words you can say for the trigger.".into(),
        ));
    }
    let norm = normalize_trigger(trigger);
    if norm.chars().count() < MIN_SNIPPET_TRIGGER_CHARS
        || trigger.chars().count() > MAX_SNIPPET_TRIGGER_CHARS
    {
        return Err(AiError::Snippet(format!(
            "Use {MIN_SNIPPET_TRIGGER_CHARS} to {MAX_SNIPPET_TRIGGER_CHARS} characters for the trigger."
        )));
    }
    if snippet.text.trim().is_empty() {
        return Err(AiError::Snippet("Add the text to insert.".to_owned()));
    }
    if snippet.text.chars().count() > MAX_SNIPPET_TEXT_CHARS {
        return Err(AiError::Snippet(format!(
            "Keep the text to {MAX_SNIPPET_TEXT_CHARS} characters or fewer."
        )));
    }
    if let Some(dup) = find_duplicate(trigger, existing, &snippet.id) {
        return Err(AiError::Snippet(format!(
            "Another snippet already uses \"{}\".",
            dup.trigger
        )));
    }
    let is_update = existing.iter().any(|s| s.id == snippet.id);
    if !is_update && existing.len() >= MAX_SNIPPETS {
        return Err(AiError::Snippet(format!(
            "You can save up to {MAX_SNIPPETS} snippets."
        )));
    }
    Ok(())
}

/// Add or replace (by ID) a snippet in settings.
pub fn save_snippet(settings: &mut Value, snippet: &SnippetEntry) -> AiResult<()> {
    validate_snippet(snippet, settings)?;
    let mut existing = load_snippets(settings);
    let cleaned = SnippetEntry {
        id: if snippet.id.trim().is_empty() {
            new_snippet_id()
        } else {
            snippet.id.trim().to_owned()
        },
        trigger: snippet.trigger.trim().to_owned(),
        text: snippet.text.clone(),
        formatted: snippet.formatted,
    };
    if let Some(slot) = existing.iter_mut().find(|s| s.id == cleaned.id) {
        *slot = cleaned;
    } else {
        existing.push(cleaned);
    }
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "dictation_snippets".to_owned(),
            Value::Array(existing.iter().map(snippet_to_json).collect()),
        );
    }
    Ok(())
}

/// Remove a snippet by ID and rewrite the saved list from valid entries.
pub fn delete_snippet(settings: &mut Value, snippet_id: &str) {
    let mut existing = load_snippets(settings);
    existing.retain(|s| s.id != snippet_id);
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "dictation_snippets".to_owned(),
            Value::Array(existing.iter().map(snippet_to_json).collect()),
        );
    }
}

fn contains_placeholder_token(text: &str) -> bool {
    let Ok(re) = Regex::new(r"\[\[S\d+\]\]") else {
        return false;
    };
    re.is_match(text)
}

/// Plan snippet expansion for `text`:
/// - If the whole utterance matches one trigger (ignoring case and punctuation), returns a `whole` plan.
/// - Otherwise replaces every non-overlapping whole-word occurrence (longest trigger first)
///   with numbered placeholders `[[S1]]`, `[[S2]]`, ...
/// - If `text` already contains a `[[S\d+]]` token, returns an empty plan to avoid collisions.
#[must_use]
pub fn plan_expansion(text: &str, snippets: &[SnippetEntry]) -> SnippetPlan {
    if text.trim().is_empty() || snippets.is_empty() || contains_placeholder_token(text) {
        return SnippetPlan {
            text: text.to_owned(),
            whole: None,
            placeholders: Vec::new(),
        };
    }

    let tokens = tokenize_with_spans(text);
    if tokens.is_empty() {
        return SnippetPlan {
            text: text.to_owned(),
            whole: None,
            placeholders: Vec::new(),
        };
    }

    let whole_norm: String = tokens
        .iter()
        .map(|t| t.normalized.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    for snippet in snippets {
        if normalize_trigger(&snippet.trigger) == whole_norm {
            return SnippetPlan {
                text: text.to_owned(),
                whole: Some(snippet.clone()),
                placeholders: Vec::new(),
            };
        }
    }

    // Prepare trigger word lists sorted longest-first (by word count, then char count).
    let mut prepared: Vec<(Vec<String>, &SnippetEntry)> = snippets
        .iter()
        .filter_map(|s| {
            let norm = normalize_trigger(&s.trigger);
            if norm.is_empty() {
                None
            } else {
                let words: Vec<String> = norm.split(' ').map(str::to_owned).collect();
                Some((words, s))
            }
        })
        .collect();
    prepared.sort_by(|a, b| {
        b.0.len().cmp(&a.0.len()).then_with(|| {
            b.1.trigger
                .chars()
                .count()
                .cmp(&a.1.trigger.chars().count())
        })
    });

    // Greedily find non-overlapping matches scanning left-to-right, longest trigger wins at each start.
    let mut matches: Vec<(usize, usize, &SnippetEntry)> = Vec::new();
    let mut token_idx = 0;
    while token_idx < tokens.len() {
        let mut matched: Option<(usize, &SnippetEntry)> = None;
        for (trigger_words, snippet) in &prepared {
            let n = trigger_words.len();
            if token_idx + n <= tokens.len()
                && (0..n).all(|k| tokens[token_idx + k].normalized == trigger_words[k])
            {
                matched = Some((n, *snippet));
                break;
            }
        }
        if let Some((len, snippet)) = matched {
            let byte_start = tokens[token_idx].start;
            let byte_end = tokens[token_idx + len - 1].end;
            matches.push((byte_start, byte_end, snippet));
            token_idx += len;
        } else {
            token_idx += 1;
        }
    }

    if matches.is_empty() {
        return SnippetPlan {
            text: text.to_owned(),
            whole: None,
            placeholders: Vec::new(),
        };
    }

    let mut out = String::with_capacity(text.len());
    let mut placeholders = Vec::with_capacity(matches.len());
    let mut cursor = 0;
    for (idx, (start, end, snippet)) in matches.into_iter().enumerate() {
        let token = format!("[[S{}]]", idx + 1);
        out.push_str(&text[cursor..start]);
        out.push_str(&token);
        cursor = end;
        placeholders.push((token, snippet.clone()));
    }
    out.push_str(&text[cursor..]);

    SnippetPlan {
        text: out,
        whole: None,
        placeholders,
    }
}

/// Cleanup-prompt instruction guarding snippet placeholders, or `""` when no placeholders exist.
#[must_use]
pub fn prompt_guard(plan: &SnippetPlan) -> String {
    if plan.placeholders.is_empty() {
        return String::new();
    }
    let tokens: Vec<&str> = plan.placeholders.iter().map(|(t, _)| t.as_str()).collect();
    format!(
        "Keep these exact placeholder tokens untouched, in place, and do not reword, drop, or duplicate them: {}.",
        tokens.join(", ")
    )
}

#[derive(Default)]
struct Variables {
    values: HashMap<String, String>,
    clipboard_ids: HashSet<String>,
}

static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{(\w+|snippet:[^{}\r\n]+)\}\}").expect("variable regex"));
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("tag regex"));

impl Variables {
    fn render(&self, snippet: &SnippetEntry) -> (String, String) {
        let plain = plain_text(snippet);
        let html = snippet_html(snippet);
        if self.values.is_empty() || !snippet.text.contains("{{") {
            return (plain, html);
        }
        let substitute = |data: &str, rich: bool| {
            VARIABLE
                .replace_all(data, |m: &regex::Captures<'_>| {
                    let key = if rich {
                        m[1].replace("&lt;", "<")
                            .replace("&gt;", ">")
                            .replace("&amp;", "&")
                    } else {
                        m[1].to_owned()
                    };
                    if key == "clipboard" && !self.clipboard_ids.contains(&snippet.id) {
                        return m[0].to_owned();
                    }
                    match self.values.get(&key) {
                        Some(value) if rich => escape_lines(value),
                        Some(value) => value.clone(),
                        None => m[0].to_owned(),
                    }
                })
                .into_owned()
        };
        // Substitute text nodes only. A variable must never create a tag, link or attribute.
        let mut rich = String::new();
        let mut cursor = 0;
        for tag in HTML_TAG.find_iter(&html) {
            rich.push_str(&substitute(&html[cursor..tag.start()], true));
            rich.push_str(tag.as_str());
            cursor = tag.end();
        }
        rich.push_str(&substitute(&html[cursor..], true));
        (substitute(&plain, false), rich)
    }
}

/// Expand `plan`'s snippets into `text` (either cleaned text or raw plan text).
#[must_use]
pub fn expand(text: &str, plan: &SnippetPlan) -> SnippetExpansion {
    expand_bound(text, plan, &Variables::default())
}

fn expand_bound(text: &str, plan: &SnippetPlan, variables: &Variables) -> SnippetExpansion {
    if let Some(whole) = &plan.whole {
        let (plain, html) = variables.render(whole);
        return SnippetExpansion {
            plain,
            html,
            ok: true,
        };
    }
    if plan.placeholders.is_empty() {
        return SnippetExpansion {
            plain: text.to_owned(),
            html: String::new(),
            ok: true,
        };
    }

    // Verify every expected placeholder appears exactly once, and no unexpected placeholder exists.
    static LOOSE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\[\[\s*[Ss]\s*(\d{1,4})\s*\]\]").expect("loose placeholder regex")
    });
    static EXACT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[\[S\d+\]\]").expect("placeholder regex"));
    let normalized = LOOSE.replace_all(text, |m: &regex::Captures<'_>| format!("[[S{}]]", &m[1]));
    let text = normalized.as_ref();
    let re = &*EXACT;
    let found_tokens: Vec<&str> = re.find_iter(text).map(|m| m.as_str()).collect();
    if found_tokens.len() != plan.placeholders.len() {
        return SnippetExpansion {
            plain: text.to_owned(),
            html: String::new(),
            ok: false,
        };
    }

    let expected_set: HashSet<&str> = plan.placeholders.iter().map(|(t, _)| t.as_str()).collect();
    let mut seen = HashSet::new();
    for tok in &found_tokens {
        if !expected_set.contains(tok) || !seen.insert(*tok) {
            return SnippetExpansion {
                plain: text.to_owned(),
                html: String::new(),
                ok: false,
            };
        }
    }

    let any_formatted = plan.placeholders.iter().any(|(_, s)| s.formatted);
    let mut plain_out = String::with_capacity(text.len());
    let mut html_out = String::new();
    let mut cursor = 0;

    for mat in re.find_iter(text) {
        let before = &text[cursor..mat.start()];
        plain_out.push_str(before);
        if any_formatted {
            html_out.push_str(&escape_lines(before));
        }

        let token = mat.as_str();
        if let Some((_, snippet)) = plan.placeholders.iter().find(|(t, _)| t == token) {
            let (plain, html) = variables.render(snippet);
            plain_out.push_str(&plain);
            if any_formatted {
                if snippet.formatted {
                    html_out.push_str(&html);
                } else {
                    html_out.push_str(&escape_lines(&plain));
                }
            }
        }
        cursor = mat.end();
    }
    let tail = &text[cursor..];
    plain_out.push_str(tail);
    if any_formatted {
        html_out.push_str(&escape_lines(tail));
    }

    SnippetExpansion {
        plain: plain_out,
        html: html_out,
        ok: true,
    }
}

/// Plain text produced by a snippet (Markdown stripped when `formatted` is `true`).
#[must_use]
pub fn plain_text(snippet: &SnippetEntry) -> String {
    if snippet.formatted {
        markdown_to_plain(&snippet.text)
    } else {
        snippet.text.clone()
    }
}

/// HTML fragment produced by a snippet when `formatted` is `true`, else `""`.
#[must_use]
pub fn snippet_html(snippet: &SnippetEntry) -> String {
    if snippet.formatted {
        markdown_to_html(&snippet.text)
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// Light Markdown renderer (plain & HTML)
// ---------------------------------------------------------------------------

fn html_escape(text: &str, quote: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quote => out.push_str("&quot;"),
            '\'' if quote => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

fn safe_href(href: &str) -> Option<String> {
    let lower = href.to_lowercase();
    for scheme in ["http://", "https://", "mailto:", "tel:"] {
        if lower.starts_with(scheme) {
            return Some(href.to_owned());
        }
    }
    if lower.starts_with("www.") {
        return Some(format!("https://{href}"));
    }
    None
}

fn is_escapable(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '#' | '+' | '-' | '.' | '!'
    )
}

fn find_closing_delim(s: &str, delim: &str, disallow_word_after: bool) -> Option<usize> {
    let mut idx = 0;
    while let Some(rel) = s[idx..].find(delim) {
        let pos = idx + rel;
        let inner = &s[..pos];
        let valid_edges = !inner.is_empty()
            && !inner.starts_with(char::is_whitespace)
            && !inner.ends_with(char::is_whitespace)
            && !(delim.len() == 1 && inner.contains('\n'));
        let after_ok = if disallow_word_after {
            !s[pos + delim.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        } else {
            true
        };
        if valid_edges && after_ok {
            return Some(pos);
        }
        idx = pos + delim.len();
    }
    None
}

fn render_inline(text: &str, as_html: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let bytes = text.as_bytes();

    while i < text.len() {
        let rest = &text[i..];

        // 1. Escaped punctuation: \<punct>
        if rest.starts_with('\\')
            && rest.len() > 1
            && let Some(next) = rest[1..].chars().next()
            && is_escapable(next)
        {
            let s = next.to_string();
            if as_html {
                out.push_str(&html_escape(&s, false));
            } else {
                out.push(next);
            }
            i += 1 + next.len_utf8();
            continue;
        }

        // 2. Link: [label](href)
        if rest.starts_with('[')
            && let Some(close_bracket) = rest[1..].find(']')
        {
            let label = &rest[1..1 + close_bracket];
            let after_bracket = &rest[1 + close_bracket + 1..];
            if !label.contains('\n')
                && after_bracket.starts_with('(')
                && let Some(close_paren) = after_bracket[1..].find(')')
            {
                let href = &after_bracket[1..1 + close_paren];
                if !href.is_empty() && !href.chars().any(char::is_whitespace) {
                    let full_len = 1 + close_bracket + 1 + 1 + close_paren + 1;
                    if let Some(safe) = safe_href(href) {
                        let rendered_label = render_inline(label, as_html);
                        if as_html {
                            out.push_str(&format!(
                                r#"<a href="{}">{}</a>"#,
                                html_escape(&safe, true),
                                rendered_label
                            ));
                        } else if rendered_label == href {
                            out.push_str(href);
                        } else {
                            out.push_str(&format!("{rendered_label} ({href})"));
                        }
                    } else if as_html {
                        out.push_str(&html_escape(&rest[..full_len], false));
                    } else {
                        out.push_str(&rest[..full_len]);
                    }
                    i += full_len;
                    continue;
                }
            }
        }

        // 3. Bare URL: http:// or https://
        if rest.starts_with("http://") || rest.starts_with("https://") {
            let mut end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"'))
                .unwrap_or(rest.len());
            while end > 0 {
                let last = rest[..end].chars().next_back().unwrap_or(' ');
                if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '\'') {
                    end -= last.len_utf8();
                } else {
                    break;
                }
            }
            if end > "https://".len().min(end) && end > 7 {
                let url = &rest[..end];
                if as_html {
                    out.push_str(&format!(
                        r#"<a href="{}">{}</a>"#,
                        html_escape(url, true),
                        html_escape(url, false)
                    ));
                } else {
                    out.push_str(url);
                }
                i += end;
                continue;
            }
        }

        let prev_is_word = i > 0
            && text[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');

        // 4. **bold**
        if rest.starts_with("**")
            && let Some(close) = find_closing_delim(&rest[2..], "**", false)
        {
            let inner = &rest[2..2 + close];
            let rendered = render_inline(inner, as_html);
            if as_html {
                out.push_str(&format!("<b>{rendered}</b>"));
            } else {
                out.push_str(&rendered);
            }
            i += 2 + close + 2;
            continue;
        }

        // 5. __bold__
        if !prev_is_word
            && rest.starts_with("__")
            && let Some(close) = find_closing_delim(&rest[2..], "__", true)
        {
            let inner = &rest[2..2 + close];
            let rendered = render_inline(inner, as_html);
            if as_html {
                out.push_str(&format!("<b>{rendered}</b>"));
            } else {
                out.push_str(&rendered);
            }
            i += 2 + close + 2;
            continue;
        }

        // 6. *italic*
        if rest.starts_with('*')
            && !rest.starts_with("**")
            && let Some(close) = find_closing_delim(&rest[1..], "*", false)
        {
            let inner = &rest[1..1 + close];
            if !inner.starts_with('*') {
                let rendered = render_inline(inner, as_html);
                if as_html {
                    out.push_str(&format!("<i>{rendered}</i>"));
                } else {
                    out.push_str(&rendered);
                }
                i += 1 + close + 1;
                continue;
            }
        }

        // 7. _italic_
        if !prev_is_word
            && rest.starts_with('_')
            && !rest.starts_with("__")
            && let Some(close) = find_closing_delim(&rest[1..], "_", true)
        {
            let inner = &rest[1..1 + close];
            if !inner.starts_with('_') {
                let rendered = render_inline(inner, as_html);
                if as_html {
                    out.push_str(&format!("<i>{rendered}</i>"));
                } else {
                    out.push_str(&rendered);
                }
                i += 1 + close + 1;
                continue;
            }
        }

        // Plain character
        let ch = rest.chars().next().unwrap_or(bytes[i] as char);
        if as_html {
            let s = ch.to_string();
            out.push_str(&html_escape(&s, false));
        } else {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    out
}

fn normalized_lines(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn parse_list_line(line: &str) -> Option<(bool, Option<u64>, usize, &str)> {
    let re = Regex::new(r"^ {0,3}(?:([-*+])|(\d{1,9})[.)])[ \t]+(.*)$").ok()?;
    let caps = re.captures(line)?;
    let is_bullet = caps.get(1).is_some();
    let number = caps.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
    let body_match = caps.get(3)?;
    Some((is_bullet, number, body_match.start(), body_match.as_str()))
}

/// Convert light Markdown into plain text (stripping inline markers, keeping list prefixes).
#[must_use]
pub fn markdown_to_plain(text: &str) -> String {
    normalized_lines(text)
        .into_iter()
        .map(|line| {
            if let Some((_, _, body_start, body)) = parse_list_line(&line) {
                format!("{}{}", &line[..body_start], render_inline(body, false))
            } else {
                render_inline(&line, false)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Convert light Markdown into a safe HTML fragment (`<ul>`, `<ol>`, `<b>`, `<i>`, `<a>`, `<br>`).
#[must_use]
pub fn markdown_to_html(text: &str) -> String {
    #[derive(PartialEq, Eq)]
    enum BlockKind {
        Text,
        Ul,
        Ol,
    }
    struct Block {
        kind: BlockKind,
        attributes: String,
        lines: Vec<String>,
    }

    let trimmed = text.trim_matches(['\r', '\n']);
    let mut blocks: Vec<Block> = Vec::new();

    for line in normalized_lines(trimmed) {
        let parsed = parse_list_line(&line);
        let (kind, number, content) = match parsed {
            None => (BlockKind::Text, None, render_inline(&line, true)),
            Some((true, _, _, body)) => (BlockKind::Ul, None, render_inline(body, true)),
            Some((false, num, _, body)) => (BlockKind::Ol, num, render_inline(body, true)),
        };

        if let Some(last) = blocks.last_mut()
            && last.kind == kind
        {
            last.lines.push(content);
            continue;
        }
        let attributes = match (kind == BlockKind::Ol, number) {
            (true, Some(n)) if n != 1 => format!(r#" start="{n}""#),
            _ => String::new(),
        };
        blocks.push(Block {
            kind,
            attributes,
            lines: vec![content],
        });
    }

    let mut out = String::new();
    let total = blocks.len();
    for (idx, mut block) in blocks.into_iter().enumerate() {
        match block.kind {
            BlockKind::Text => {
                if idx > 0 {
                    while block.lines.first().is_some_and(|l| l.trim().is_empty()) {
                        block.lines.remove(0);
                    }
                }
                if idx + 1 < total {
                    while block.lines.last().is_some_and(|l| l.trim().is_empty()) {
                        block.lines.pop();
                    }
                }
                out.push_str(&block.lines.join("<br>"));
            }
            BlockKind::Ul => {
                out.push_str("<ul>");
                for item in block.lines {
                    out.push_str(&format!("<li>{item}</li>"));
                }
                out.push_str("</ul>");
            }
            BlockKind::Ol => {
                out.push_str(&format!("<ol{}>", block.attributes));
                for item in block.lines {
                    out.push_str(&format!("<li>{item}</li>"));
                }
                out.push_str("</ol>");
            }
        }
    }
    out
}

/// Escape plain text lines to HTML with `<br>` line breaks.
#[must_use]
pub fn escape_lines(text: &str) -> String {
    normalized_lines(text)
        .into_iter()
        .map(|l| html_escape(&l, false))
        .collect::<Vec<_>>()
        .join("<br>")
}
