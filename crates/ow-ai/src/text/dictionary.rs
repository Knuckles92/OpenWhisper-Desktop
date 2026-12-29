//! Personal dictionary: `"sounds like"` replacements, cleanup prompt block,
//! recognition hints, spelling-rule migration, and learning candidates from manual edits.
//!
//! Mirrors OpenWhisper's `services/dictionary.py` and `fv_text::dictionary`.
//! User dictionary terms are private user content and are never logged.

use std::collections::{HashMap, HashSet};

use ow_core::DictionaryEntry;
use ow_core::domain::{
    MAX_DICTIONARY_HEARD_VARIANTS, MAX_DICTIONARY_TERM_CHARS, MAX_DICTIONARY_TERMS,
};
use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value};
use similar::{Algorithm, DiffOp, capture_diff_slices};
use uuid::Uuid;

use crate::error::{AiError, AiResult};

/// Maximum speech-model vocabulary hints passed to recognition engines.
pub const MAX_RECOGNITION_PHRASES: usize = 50;
/// Maximum dictionary terms included in the AI cleanup prompt.
pub const PROMPT_MAX_TERMS: usize = 200;
/// Maximum code points for the dictionary prompt block so it fits 4k-context local models.
pub const PROMPT_MAX_CHARS: usize = 2_400;
/// Maximum protected words listed in the cleanup prompt.
pub const PROMPT_MAX_PROTECTED: usize = 50;
/// Seconds after paste before re-reading the text field to detect manual edits.
pub const LEARN_DELAY_S: f64 = 4.0;
/// Number of sightings of the same correction before learning the word.
pub const LEARN_SIGHTINGS: usize = 2;

const STRIP_PUNCT: &[char] = &[
    '.', ',', '!', '?', ';', ':', '"', '“', '”', '\'', '‘', '’', '(', ')', '[', ']', '{', '}', '<',
    '>', '«', '»', '…',
];

/// Collapse runs of Unicode whitespace into single ASCII spaces and trim ends.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Case-folded comparison key for dictionary terms.
#[must_use]
fn fold_key(text: &str) -> String {
    collapse_whitespace(text).to_lowercase()
}

/// Serialize a [`DictionaryEntry`] to OpenWhisper's settings JSON shape.
/// `"protected"` is omitted when `false` to match upstream format.
#[must_use]
pub fn term_to_json(entry: &DictionaryEntry) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(entry.id.clone()));
    obj.insert("term".to_owned(), Value::String(entry.term.clone()));
    obj.insert("starred".to_owned(), Value::Bool(entry.starred));
    obj.insert(
        "heard".to_owned(),
        Value::Array(entry.heard.iter().cloned().map(Value::String).collect()),
    );
    obj.insert("learned".to_owned(), Value::Bool(entry.learned));
    obj.insert("new".to_owned(), Value::Bool(entry.new));
    if entry.protected {
        obj.insert("protected".to_owned(), Value::Bool(true));
    }
    Value::Object(obj)
}

/// Parse valid dictionary entries from a raw JSON array, tolerantly skipping malformed items,
/// deduplicating by case-folded term (keeping first), and capping at [`MAX_DICTIONARY_TERMS`].
#[must_use]
pub fn parse_terms(raw: &Value) -> Vec<DictionaryEntry> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_terms = HashSet::new();
    let mut seen_ids = HashSet::new();

    for item in items {
        if out.len() >= MAX_DICTIONARY_TERMS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(term_raw) = obj.get("term").and_then(Value::as_str) else {
            continue;
        };
        let term = collapse_whitespace(term_raw);
        if term.is_empty() || term.chars().count() > MAX_DICTIONARY_TERM_CHARS {
            continue;
        }
        let folded = term.to_lowercase();
        if !seen_terms.insert(folded.clone()) {
            continue;
        }

        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && seen_ids.insert((*s).to_owned()))
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let generated = Uuid::new_v4().simple().to_string();
                seen_ids.insert(generated.clone());
                generated
            });

        let starred = obj.get("starred").and_then(Value::as_bool).unwrap_or(false);
        let learned = obj.get("learned").and_then(Value::as_bool).unwrap_or(false);
        let is_new = learned && obj.get("new").and_then(Value::as_bool).unwrap_or(false);
        let protected = obj
            .get("protected")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut heard = Vec::new();
        if let Some(arr) = obj.get("heard").and_then(Value::as_array) {
            let mut seen_heard = HashSet::new();
            for h in arr {
                if heard.len() >= MAX_DICTIONARY_HEARD_VARIANTS {
                    break;
                }
                let Some(s) = h.as_str() else {
                    continue;
                };
                let cleaned = collapse_whitespace(s);
                if cleaned.is_empty() || cleaned.chars().count() > MAX_DICTIONARY_TERM_CHARS {
                    continue;
                }
                let h_fold = cleaned.to_lowercase();
                if h_fold == folded || !seen_heard.insert(h_fold) {
                    continue;
                }
                heard.push(cleaned);
            }
        }

        out.push(DictionaryEntry {
            id,
            term,
            starred,
            heard,
            learned,
            new: is_new,
            protected,
        });
    }
    out
}

/// Load dictionary entries from a raw settings JSON object (`dictation_dictionary`).
#[must_use]
pub fn load_dictionary(settings: &Value) -> Vec<DictionaryEntry> {
    settings
        .get("dictation_dictionary")
        .map(parse_terms)
        .unwrap_or_default()
}

/// Extract speech-model vocabulary hints from settings: starred terms first, capped at
/// [`MAX_RECOGNITION_PHRASES`]. Empty when `dictionary_steer_recognition` is explicitly `false`.
#[must_use]
pub fn recognition_phrases(settings: &Value) -> Vec<String> {
    let steer = settings
        .get("dictionary_steer_recognition")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !steer {
        return Vec::new();
    }
    phrases_for_terms(&load_dictionary(settings))
}

/// Select vocabulary hints from a typed dictionary, preserving order within each priority.
#[must_use]
pub fn phrases_for_terms(terms: &[DictionaryEntry]) -> Vec<String> {
    let mut phrases = Vec::new();
    for entry in terms
        .iter()
        .filter(|t| t.starred)
        .chain(terms.iter().filter(|t| !t.starred))
    {
        if phrases.len() >= MAX_RECOGNITION_PHRASES {
            break;
        }
        phrases.push(entry.term.clone());
    }
    phrases
}

/// Parse user-typed `"sounds like"` variants split on commas, semicolons, and newlines.
#[must_use]
pub fn parse_heard(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in text.split([',', ';', '\n', '\r']) {
        let cleaned = collapse_whitespace(part);
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            out.push(cleaned);
        }
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Replace every user-entered `"sounds like"` variant with its canonical dictionary term.
///
/// Rules:
/// - Whole-word match, Unicode casefold-insensitive (`İ`↔`i`, `ß`↔`ss`, ligatures, `ς`↔`σ`),
///   longest variant first, single pass.
/// - Starred terms win when two terms share the same `"sounds like"` variant.
/// - Learned terms never perform automatic post-ASR replacement.
#[must_use]
pub fn apply_replacements(text: &str, terms: &[DictionaryEntry]) -> String {
    if text.is_empty() || terms.is_empty() {
        return text.to_owned();
    }

    // Collect (folded_variant -> replacement_term) with starred priority.
    let mut variant_map: HashMap<String, String> = HashMap::new();
    for entry in terms
        .iter()
        .filter(|t| !t.learned && t.starred)
        .chain(terms.iter().filter(|t| !t.learned && !t.starred))
    {
        let term = collapse_whitespace(&entry.term);
        if term.is_empty() {
            continue;
        }
        for variant in &entry.heard {
            let cleaned = collapse_whitespace(variant);
            if cleaned.is_empty() {
                continue;
            }
            let key = crate::text::vocabulary::fold_str(&cleaned);
            if !key.is_empty() {
                variant_map.entry(key).or_insert_with(|| term.clone());
            }
        }
    }

    if variant_map.is_empty() {
        return text.to_owned();
    }

    // Sort longest folded variant first for deterministic longest-first alternation.
    let mut variants: Vec<(String, String)> = variant_map.into_iter().collect();
    variants.sort_by(|a, b| {
        b.0.chars()
            .count()
            .cmp(&a.0.chars().count())
            .then_with(|| b.0.len().cmp(&a.0.len()))
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut pattern = String::new();
    let mut replacement_lookup: HashMap<String, String> = HashMap::new();
    for (idx, (folded_key, replacement)) in variants.iter().enumerate() {
        if idx > 0 {
            pattern.push('|');
        }
        // Match flexible internal whitespace inside multi-word variants.
        let escaped_parts: Vec<String> = folded_key.split_whitespace().map(regex::escape).collect();
        pattern.push_str(&escaped_parts.join(r"\s+"));
        replacement_lookup.insert(folded_key.clone(), replacement.clone());
    }

    let Ok(regex) = RegexBuilder::new(&pattern).build() else {
        return text.to_owned();
    };

    let (folded, origin) = crate::text::vocabulary::fold_with_origin(text);
    if folded.is_empty() {
        return text.to_owned();
    }

    let mut folded_byte_to_char: Vec<(usize, usize)> = folded
        .char_indices()
        .enumerate()
        .map(|(ci, (bi, _))| (bi, ci))
        .collect();
    let folded_char_len = folded_byte_to_char.len();
    folded_byte_to_char.push((folded.len(), folded_char_len));

    let byte_to_char = |byte_pos: usize| -> Option<usize> {
        folded_byte_to_char
            .binary_search_by_key(&byte_pos, |&(b, _)| b)
            .ok()
            .map(|idx| folded_byte_to_char[idx].1)
    };

    let mut orig_char_to_byte: Vec<usize> = text.char_indices().map(|(bi, _)| bi).collect();
    orig_char_to_byte.push(text.len());
    let orig_chars: Vec<char> = text.chars().collect();
    let folded_chars: Vec<char> = folded.chars().collect();

    let mut out = String::with_capacity(text.len());
    let mut orig_cursor_char = 0usize;
    let mut folded_cursor_byte = 0usize;

    while folded_cursor_byte < folded.len() {
        let Some(mat) = regex.find_at(&folded, folded_cursor_byte) else {
            break;
        };
        let m_start_byte = mat.start();
        let m_end_byte = mat.end();
        let (Some(start_ci), Some(end_ci)) = (byte_to_char(m_start_byte), byte_to_char(m_end_byte))
        else {
            break;
        };
        if start_ci == end_ci {
            let step = folded[m_start_byte..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            folded_cursor_byte = m_start_byte + step;
            continue;
        }

        let starts_word = is_word_char(folded_chars[start_ci]);
        let ends_word = is_word_char(folded_chars[end_ci - 1]);
        let left_ok = !starts_word || start_ci == 0 || !is_word_char(folded_chars[start_ci - 1]);
        let right_ok =
            !ends_word || end_ci >= folded_char_len || !is_word_char(folded_chars[end_ci]);

        let orig_start_char = origin[start_ci];
        let orig_last_char = origin[end_ci - 1];
        let split_start = start_ci > 0 && origin[start_ci - 1] == orig_start_char;
        let split_end = end_ci < folded_char_len && origin[end_ci] == orig_last_char;

        if left_ok && right_ok && !split_start && !split_end {
            let matched_key = collapse_whitespace(mat.as_str());
            if let Some(replacement) = replacement_lookup.get(&matched_key) {
                let mut orig_end_char = orig_last_char + 1;
                while orig_end_char < orig_chars.len()
                    && orig_chars[orig_end_char] == '\u{0307}'
                    && (end_ci >= folded_char_len || origin[end_ci] > orig_end_char)
                {
                    orig_end_char += 1;
                }
                let src_start_byte = orig_char_to_byte[orig_start_char];
                let cur_byte = orig_char_to_byte[orig_cursor_char];
                out.push_str(&text[cur_byte..src_start_byte]);
                out.push_str(replacement);
                orig_cursor_char = orig_end_char;
                folded_cursor_byte = m_end_byte;
                continue;
            }
        }

        let step = folded[m_start_byte..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        folded_cursor_byte = m_start_byte + step;
    }

    let tail_byte = orig_char_to_byte[orig_cursor_char];
    out.push_str(&text[tail_byte..]);
    out
}

/// Build the AI cleanup prompt block listing personal dictionary spellings and protected words.
/// Starred terms come first, bounded by [`PROMPT_MAX_TERMS`] and [`PROMPT_MAX_CHARS`].
#[must_use]
pub fn prompt_block(terms: &[DictionaryEntry]) -> String {
    if terms.is_empty() {
        return String::new();
    }

    let ordered: Vec<&DictionaryEntry> = terms
        .iter()
        .filter(|t| t.starred)
        .chain(terms.iter().filter(|t| !t.starred))
        .collect();

    let header =
        "Personal dictionary (use these exact spellings when these words or names appear):";
    let mut lines: Vec<String> = Vec::new();
    let mut char_budget = header.chars().count();

    for entry in ordered.iter().take(PROMPT_MAX_TERMS) {
        let term = collapse_whitespace(&entry.term);
        if term.is_empty() {
            continue;
        }
        let item = if !entry.learned && !entry.heard.is_empty() {
            format!("{} (may be heard as: {})", term, entry.heard.join(", "))
        } else {
            term
        };
        let extra = item.chars().count() + 2; // ", " or newline
        if !lines.is_empty() && char_budget + extra > PROMPT_MAX_CHARS {
            break;
        }
        char_budget += extra;
        lines.push(item);
    }

    if lines.is_empty() {
        return String::new();
    }

    let mut out = format!("{header}\n{}", lines.join(", "));

    let protected: Vec<String> = ordered
        .iter()
        .filter(|t| t.protected)
        .take(PROMPT_MAX_PROTECTED)
        .map(|t| collapse_whitespace(&t.term))
        .filter(|s| !s.is_empty())
        .collect();
    if !protected.is_empty() {
        out.push_str("\n\nProtected spellings (never replace or rewrite these words): ");
        out.push_str(&protected.join(", "));
    }

    out
}

/// Short summary string for the Settings rail (e.g. `"12 words · 2 new"`, or `"No words yet"`).
#[must_use]
pub fn summary(settings: &Value) -> String {
    let terms = load_dictionary(settings);
    if terms.is_empty() {
        return "No words yet".to_owned();
    }
    let count = terms.len();
    let word_label = if count == 1 { "word" } else { "words" };
    let new_count = terms.iter().filter(|t| t.learned && t.new).count();
    if new_count > 0 {
        format!("{count} {word_label} · {new_count} new")
    } else {
        format!("{count} {word_label}")
    }
}

/// Validate and normalize a spelling and its "sounds like" variants for storage.
pub fn validate_term_and_heard(
    raw_term: &str,
    raw_heard: &[String],
) -> AiResult<(String, Vec<String>)> {
    let term = collapse_whitespace(raw_term);
    if term.is_empty() {
        return Err(AiError::Dictionary("Type a word or name first.".to_owned()));
    }
    if term.chars().count() > MAX_DICTIONARY_TERM_CHARS {
        return Err(AiError::Dictionary(format!(
            "Keep words under {MAX_DICTIONARY_TERM_CHARS} characters."
        )));
    }
    let term_folded = term.to_lowercase();
    let mut heard = Vec::new();
    let mut seen = HashSet::new();
    for h in raw_heard {
        let cleaned = collapse_whitespace(h);
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.chars().count() > MAX_DICTIONARY_TERM_CHARS {
            return Err(AiError::Dictionary(format!(
                "Keep each \"sounds like\" under {MAX_DICTIONARY_TERM_CHARS} characters."
            )));
        }
        let key = cleaned.to_lowercase();
        if key == term_folded || !seen.insert(key) {
            continue;
        }
        heard.push(cleaned);
    }
    if heard.len() > MAX_DICTIONARY_HEARD_VARIANTS {
        return Err(AiError::Dictionary(format!(
            "Up to {MAX_DICTIONARY_HEARD_VARIANTS} \"sounds like\" spellings per word."
        )));
    }
    Ok((term, heard))
}

fn store_terms(settings: &mut Value, terms: &[DictionaryEntry]) {
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(obj) = settings.as_object_mut() {
        obj.insert(
            "dictation_dictionary".to_owned(),
            Value::Array(terms.iter().map(term_to_json).collect()),
        );
    }
}

/// Add a term at the top of the dictionary, or merge into an existing case-insensitive match.
pub fn add_term(
    settings: &mut Value,
    term: &str,
    heard: &[String],
    starred: bool,
) -> AiResult<DictionaryEntry> {
    let (cleaned_term, cleaned_heard) = validate_term_and_heard(term, heard)?;
    let folded = cleaned_term.to_lowercase();
    let mut terms = load_dictionary(settings);

    if let Some(existing) = terms.iter_mut().find(|e| e.term.to_lowercase() == folded) {
        let mut merged_heard = existing.heard.clone();
        let mut seen: HashSet<String> = merged_heard.iter().map(|h| h.to_lowercase()).collect();
        for h in cleaned_heard {
            let key = h.to_lowercase();
            if seen.insert(key) {
                if merged_heard.len() >= MAX_DICTIONARY_HEARD_VARIANTS {
                    return Err(AiError::Dictionary(format!(
                        "Up to {MAX_DICTIONARY_HEARD_VARIANTS} \"sounds like\" spellings per word."
                    )));
                }
                merged_heard.push(h);
            }
        }
        let changed = existing.term != cleaned_term
            || existing.heard != merged_heard
            || (starred && !existing.starred)
            || existing.learned
            || existing.new;
        if !changed {
            return Err(AiError::Dictionary(format!(
                "\"{cleaned_term}\" is already in your dictionary."
            )));
        }
        existing.term = cleaned_term;
        existing.heard = merged_heard;
        existing.starred = existing.starred || starred;
        existing.learned = false;
        existing.new = false;
        let updated = existing.clone();
        store_terms(settings, &terms);
        return Ok(updated);
    }

    if terms.len() >= MAX_DICTIONARY_TERMS {
        return Err(AiError::Dictionary(format!(
            "Your dictionary can hold up to {MAX_DICTIONARY_TERMS} words."
        )));
    }

    let entry = DictionaryEntry {
        id: Uuid::new_v4().simple().to_string(),
        term: cleaned_term,
        starred,
        heard: cleaned_heard,
        learned: false,
        new: false,
        protected: false,
    };
    terms.insert(0, entry.clone());
    store_terms(settings, &terms);
    Ok(entry)
}

/// Replace an existing term's spelling and `"sounds like"` variants.
pub fn update_term(
    settings: &mut Value,
    term_id: &str,
    term: &str,
    heard: &[String],
) -> AiResult<DictionaryEntry> {
    let (cleaned_term, cleaned_heard) = validate_term_and_heard(term, heard)?;
    let folded = cleaned_term.to_lowercase();
    let mut terms = load_dictionary(settings);

    let Some(pos) = terms.iter().position(|e| e.id == term_id) else {
        return Err(AiError::Dictionary(
            "That word is no longer in your dictionary.".to_owned(),
        ));
    };
    if terms
        .iter()
        .enumerate()
        .any(|(i, e)| i != pos && e.term.to_lowercase() == folded)
    {
        return Err(AiError::Dictionary(format!(
            "\"{cleaned_term}\" is already in your dictionary."
        )));
    }

    terms[pos].term = cleaned_term;
    terms[pos].heard = cleaned_heard;
    terms[pos].learned = false;
    terms[pos].new = false;
    let updated = terms[pos].clone();
    store_terms(settings, &terms);
    Ok(updated)
}

/// Update starred state of a term (also drops the `new` badge).
pub fn set_starred(
    settings: &mut Value,
    term_id: &str,
    starred: bool,
) -> AiResult<DictionaryEntry> {
    let mut terms = load_dictionary(settings);
    let Some(entry) = terms.iter_mut().find(|e| e.id == term_id) else {
        return Err(AiError::Dictionary(
            "That word is no longer in your dictionary.".to_owned(),
        ));
    };
    entry.starred = starred;
    entry.new = false;
    let updated = entry.clone();
    store_terms(settings, &terms);
    Ok(updated)
}

/// Delete a term by ID, returning the removed term if present.
pub fn delete_term(settings: &mut Value, term_id: &str) -> Option<DictionaryEntry> {
    let mut terms = load_dictionary(settings);
    let pos = terms.iter().position(|e| e.id == term_id)?;
    let removed = terms.remove(pos);
    store_terms(settings, &terms);
    Some(removed)
}

/// Undo a learned entry; user-added or edited words are kept.
pub fn undo_learned(settings: &mut Value, term_id: &str) -> Option<DictionaryEntry> {
    let mut terms = load_dictionary(settings);
    let pos = terms.iter().position(|e| e.id == term_id && e.learned)?;
    let removed = terms.remove(pos);
    store_terms(settings, &terms);
    Some(removed)
}

/// Mark all new learned terms as reviewed, returning how many badges were cleared.
pub fn clear_new(settings: &mut Value) -> usize {
    let mut terms = load_dictionary(settings);
    let mut cleared = 0;
    for entry in &mut terms {
        if entry.new {
            entry.new = false;
            cleared += 1;
        }
    }
    if cleared > 0 {
        store_terms(settings, &terms);
    }
    cleared
}

/// Record a word learned from a user's manual correction.
pub fn add_learned(
    settings: &mut Value,
    word: &str,
    is_protected: bool,
) -> Option<DictionaryEntry> {
    let learn_enabled = settings
        .get("dictionary_learn_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !learn_enabled {
        return None;
    }
    let cleaned = collapse_whitespace(word);
    if cleaned.is_empty() || cleaned.chars().count() > MAX_DICTIONARY_TERM_CHARS {
        return None;
    }
    let folded = cleaned.to_lowercase();
    let mut terms = load_dictionary(settings);
    if let Some(existing) = terms.iter_mut().find(|e| e.term.to_lowercase() == folded) {
        if is_protected && !existing.protected {
            existing.protected = true;
            let updated = existing.clone();
            store_terms(settings, &terms);
            return Some(updated);
        }
        return None;
    }
    if terms.len() >= MAX_DICTIONARY_TERMS {
        return None;
    }
    let entry = DictionaryEntry {
        id: Uuid::new_v4().simple().to_string(),
        term: cleaned,
        starred: false,
        heard: Vec::new(),
        learned: true,
        new: true,
        protected: is_protected,
    };
    terms.insert(0, entry.clone());
    store_terms(settings, &terms);
    Some(entry)
}

/// Find a saved dictionary entry by spelling (case-insensitive, collapsed whitespace).
#[must_use]
pub fn find_term(settings: &Value, text: &str) -> Option<DictionaryEntry> {
    let key = fold_key(text);
    if key.is_empty() {
        return None;
    }
    load_dictionary(settings)
        .into_iter()
        .find(|e| e.term.to_lowercase() == key)
}

/// Parse a plain spelling rule from Learned Rules into `(term, heard_variants)`.
///
/// Recognizes forms such as:
/// - `Always spell my name "Alex Rivera".`
/// - `Spell "jon" as "John"`
/// - `Spell it "Ksenia", not "Sonia"`
#[must_use]
pub fn spelling_rule(rule: &str) -> Option<(String, Vec<String>)> {
    let trimmed = rule.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 160 || trimmed.contains(';') {
        return None;
    }

    // Pattern 1: Spell "heard" as "term"
    let re_as =
        Regex::new(r#"(?i)^(?:always\s+)?spell\s+["“']([^"”']+)["”']\s+as\s+["“']([^"”']+)["”']$"#)
            .ok()?;
    if let Some(cap) = re_as.captures(trimmed) {
        let heard = collapse_whitespace(&cap[1]);
        let term = collapse_whitespace(&cap[2]);
        if !term.is_empty() && term.chars().count() <= MAX_DICTIONARY_TERM_CHARS {
            let variants = if heard.is_empty() || heard.eq_ignore_ascii_case(&term) {
                Vec::new()
            } else {
                vec![heard]
            };
            return Some((term, variants));
        }
    }

    // Pattern 2: Spell [it|my name|...] "term", not "heard"
    let re_not = Regex::new(
        r#"(?i)^(?:always\s+)?spell\s+(?:it\s+|my\s+name\s+|the\s+user'?s\s+name\s+)?["“']([^"”']+)["”']\s*,?\s*not\s+["“']([^"”']+)["”']$"#,
    )
    .ok()?;
    if let Some(cap) = re_not.captures(trimmed) {
        let term = collapse_whitespace(&cap[1]);
        let heard = collapse_whitespace(&cap[2]);
        if !term.is_empty() && term.chars().count() <= MAX_DICTIONARY_TERM_CHARS {
            let variants = if heard.is_empty() || heard.eq_ignore_ascii_case(&term) {
                Vec::new()
            } else {
                vec![heard]
            };
            return Some((term, variants));
        }
    }

    // Pattern 3: Always spell [my name|the user's name|it] "term"
    let re_single = Regex::new(
        r#"(?i)^(?:always\s+)?spell\s+(?:my\s+name\s+|the\s+user'?s\s+name\s+|it\s+)?["“']([^"”']+)["”']$"#,
    )
    .ok()?;
    if let Some(cap) = re_single.captures(trimmed) {
        let term = collapse_whitespace(&cap[1]);
        if !term.is_empty() && term.chars().count() <= MAX_DICTIONARY_TERM_CHARS {
            return Some((term, Vec::new()));
        }
    }

    None
}

/// Return all stored learned cleanup rules that are plain spellings.
#[must_use]
pub fn spelling_rules(settings: &Value) -> Vec<String> {
    let Some(arr) = settings
        .get("transcript_cleanup_rules")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|r| spelling_rule(r).is_some())
        .map(str::to_owned)
        .collect()
}

/// Migrate plain spelling rules from `transcript_cleanup_rules` into `dictation_dictionary`.
/// Returns how many rules were migrated.
pub fn move_spelling_rules(settings: &mut Value) -> usize {
    let existing_rules: Vec<String> = settings
        .get("transcript_cleanup_rules")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut kept_rules = Vec::new();
    let mut moved = 0;

    for rule in existing_rules {
        if let Some((term, heard)) = spelling_rule(&rule) {
            if find_term(settings, &term).is_some() {
                // Already in dictionary; merge heard variants if any, then drop rule.
                let _ = add_term(settings, &term, &heard, false);
                moved += 1;
            } else if add_term(settings, &term, &heard, false).is_ok() {
                moved += 1;
            } else {
                kept_rules.push(rule);
            }
        } else {
            kept_rules.push(rule);
        }
    }

    if moved > 0
        && let Some(obj) = settings.as_object_mut()
    {
        obj.insert(
            "transcript_cleanup_rules".to_owned(),
            Value::Array(kept_rules.into_iter().map(Value::String).collect()),
        );
    }
    moved
}

// ---------------------------------------------------------------------------
// Learning from manual edits (pure alignment & sighting tracker)
// ---------------------------------------------------------------------------

/// Tokenize text for edit-alignment learning: split on whitespace and trim surrounding punctuation.
#[must_use]
pub fn correction_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|piece| piece.trim_matches(STRIP_PUNCT))
        .filter(|piece| !piece.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Core set of common English words never auto-learned as personal dictionary terms.
const COMMON_WORDS: &[&str] = &[
    "about",
    "above",
    "after",
    "again",
    "against",
    "all",
    "also",
    "always",
    "and",
    "another",
    "any",
    "are",
    "around",
    "back",
    "because",
    "been",
    "before",
    "being",
    "below",
    "between",
    "both",
    "but",
    "call",
    "came",
    "can",
    "change",
    "come",
    "could",
    "day",
    "did",
    "different",
    "does",
    "doing",
    "done",
    "down",
    "during",
    "each",
    "even",
    "every",
    "few",
    "find",
    "first",
    "for",
    "from",
    "get",
    "give",
    "going",
    "good",
    "got",
    "great",
    "had",
    "has",
    "have",
    "her",
    "here",
    "him",
    "his",
    "home",
    "how",
    "into",
    "its",
    "just",
    "keep",
    "know",
    "last",
    "leave",
    "left",
    "let",
    "like",
    "line",
    "little",
    "long",
    "look",
    "made",
    "make",
    "many",
    "may",
    "mean",
    "might",
    "more",
    "most",
    "much",
    "must",
    "name",
    "need",
    "never",
    "new",
    "next",
    "not",
    "now",
    "off",
    "old",
    "one",
    "only",
    "open",
    "other",
    "our",
    "out",
    "over",
    "own",
    "part",
    "people",
    "place",
    "plan",
    "please",
    "point",
    "put",
    "quite",
    "really",
    "right",
    "said",
    "same",
    "say",
    "see",
    "seem",
    "send",
    "sent",
    "set",
    "she",
    "should",
    "show",
    "since",
    "small",
    "some",
    "something",
    "soon",
    "start",
    "state",
    "still",
    "such",
    "sure",
    "take",
    "talk",
    "tell",
    "than",
    "thank",
    "thanks",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "though",
    "thought",
    "three",
    "through",
    "time",
    "today",
    "together",
    "tomorrow",
    "too",
    "try",
    "turn",
    "two",
    "under",
    "until",
    "use",
    "used",
    "using",
    "very",
    "want",
    "was",
    "way",
    "week",
    "well",
    "went",
    "were",
    "what",
    "when",
    "where",
    "whether",
    "which",
    "while",
    "who",
    "why",
    "will",
    "with",
    "without",
    "word",
    "work",
    "world",
    "would",
    "write",
    "year",
    "years",
    "yes",
    "yet",
    "you",
    "your",
];

/// Returns `true` when `word` is too common to be learned as a personal dictionary spelling.
#[must_use]
pub fn is_common_word(word: &str) -> bool {
    let lower = word.to_lowercase();
    COMMON_WORDS.binary_search(&lower.as_str()).is_ok()
}

fn normalize_for_trivial_diff(word: &str) -> String {
    word.to_lowercase()
        .chars()
        .filter(|&c| c != '\'' && c != '’' && c != '-')
        .collect()
}

/// Detect a single-word manual edit between `pasted` text and `reread` text around the caret.
///
/// Returns `Some((replaced_pasted_word, user_corrected_word))` when:
/// - `pasted` has at least 3 tokens,
/// - `reread` aligns with `pasted` with at least 2 unchanged anchor words,
/// - exactly one pasted word was replaced by one other word (text typed before/after is ignored),
/// - the replacement is >= 3 chars, contains a letter, is not a common word, and differs by
///   more than case, apostrophes, or hyphens.
#[must_use]
pub fn learned_correction(pasted: &str, reread: &str) -> Option<(String, String)> {
    let (tokens, index, restored) = correction(pasted, reread)?;
    Some((tokens[index].clone(), restored))
}

fn correction(pasted: &str, reread: &str) -> Option<(Vec<String>, usize, String)> {
    let tokens = correction_tokens(pasted);
    let seen = correction_tokens(reread);
    if tokens.len() < 3 || tokens.len() > seen.len() {
        return None;
    }
    let fold = |words: &[String]| {
        words
            .iter()
            .map(|s| s.to_lowercase().replace('’', "'"))
            .collect::<Vec<_>>()
    };
    let (a, b) = (fold(&tokens), fold(&seen));
    let mut edit = None;
    let mut anchors = 0;
    for op in &capture_diff_slices(Algorithm::Myers, &a, &b) {
        match *op {
            DiffOp::Equal { len, .. } => anchors += len,
            DiffOp::Insert { old_index, .. } if old_index == 0 || old_index == a.len() => {}
            DiffOp::Replace {
                old_index,
                old_len: 1,
                new_index,
                new_len: 1,
            } if edit.is_none() => edit = Some((old_index, new_index)),
            _ => return None,
        }
    }
    if anchors < 2 {
        return None;
    }
    let (index, new_index) = edit?;
    let replaced = &tokens[index];
    let restored = seen[new_index].clone();
    if !restored
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '\'' | '’' | '_'))
    {
        return None;
    }
    if restored.chars().count() < 3
        || restored.chars().count() > MAX_DICTIONARY_TERM_CHARS
        || !restored.chars().any(char::is_alphabetic)
        || is_common_word(&restored)
    {
        return None;
    }
    if normalize_for_trivial_diff(replaced) == normalize_for_trivial_diff(&restored) {
        return None;
    }

    Some((tokens, index, restored))
}

/// Require the same one-word edit in both directions to avoid learning from a repeated phrase.
fn restores_edit(before: &str, pasted: &[String], index: usize, restored: &str) -> bool {
    fn aligned(a: &[String], b: &[String], index: usize) -> Option<usize> {
        let mut found = None;
        let mut anchors = 0;
        for op in &capture_diff_slices(Algorithm::Myers, a, b) {
            match *op {
                DiffOp::Equal { len, .. } => anchors += len,
                DiffOp::Replace {
                    old_index,
                    old_len: 1,
                    new_index,
                    new_len: 1,
                } if new_index == index => found = Some(old_index),
                _ => {}
            }
        }
        found.filter(|_| anchors >= 2)
    }
    let words = correction_tokens(before);
    let bare = |tokens: &[String]| {
        tokens
            .iter()
            .map(|s| normalize_for_trivial_diff(s))
            .collect::<Vec<_>>()
    };
    let (mut a, mut b) = (bare(&words), bare(pasted));
    let Some(at) = aligned(&a, &b, index) else {
        return false;
    };
    a.reverse();
    b.reverse();
    aligned(&a, &b, b.len() - 1 - index) == Some(a.len() - 1 - at)
        && words[at].to_lowercase() == restored.to_lowercase()
}

/// Returns `true` if a manual edit restored a word that AI cleanup had previously changed.
#[must_use]
pub fn reverted_cleanup(before_cleanup: Option<&str>, replaced: &str, restored: &str) -> bool {
    let Some(raw) = before_cleanup else {
        return false;
    };
    if raw.trim().is_empty() {
        return false;
    }
    let raw_tokens: HashSet<String> = correction_tokens(raw)
        .into_iter()
        .map(|t| t.to_lowercase())
        .collect();
    raw_tokens.contains(&restored.to_lowercase()) && !raw_tokens.contains(&replaced.to_lowercase())
}

/// Tracks repeated sightings of the same manual correction before promoting it to a learned term.
#[derive(Debug, Default)]
pub struct CorrectionTracker {
    sightings: HashMap<String, usize>,
}

impl CorrectionTracker {
    /// Create a fresh tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A confirmed undo of an AI edit is protected immediately. Other spellings
    /// need two independent sightings within this session.
    pub fn observe(
        &mut self,
        pasted: &str,
        reread: &str,
        before_cleanup: Option<&str>,
    ) -> Option<(String, bool)> {
        let (tokens, index, restored) = correction(pasted, reread)?;
        let key = restored.to_lowercase();
        let protected =
            before_cleanup.is_some_and(|raw| restores_edit(raw, &tokens, index, &restored));
        let count = self.sightings.entry(key.clone()).or_default();
        *count += 1;
        if protected || *count >= LEARN_SIGHTINGS {
            self.sightings.remove(&key);
            return Some((restored, protected));
        }
        None
    }
}
