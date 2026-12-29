//! Unicode caseless folding with origin mapping and single-pass whole-word term replacement.
//!
//! Mirrors OpenWhisper's `services/vocabulary.py` (`_fold_with_origin` and `replace_terms`).
//! Handles Turkish dotted `İ` (U+0130), combining dot above (U+0307) after `i`, German `ß`/`ẞ`,
//! Greek final sigma `ς`, Kelvin sign `K`, long s `ſ`, typographic ligatures (`ﬀ`, `ﬁ`, `ﬂ`,
//! `ﬃ`, `ﬄ`, `ﬅ`, `ﬆ`), and origin-boundary guards so a match never splits a single source
//! character that folded into multiple characters.

use std::collections::HashMap;

use regex::Regex;

const COMBINING_DOT_ABOVE: char = '\u{0307}';

/// Apply full Unicode simple + multi-char case folding for one scalar value,
/// folding Turkish `İ` (U+0130) directly to `"i"`.
fn casefold_char(ch: char, out: &mut String) {
    match ch {
        // Turkish dotted capital I -> 'i' (without combining dot above)
        '\u{0130}' => out.push('i'),
        // German sharp s (lower & upper) -> "ss"
        '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"),
        // Greek final sigma -> medial sigma
        '\u{03C2}' => out.push('\u{03C3}'),
        // Kelvin sign -> 'k'
        '\u{212A}' => out.push('k'),
        // Latin small letter long s -> 's'
        '\u{017F}' => out.push('s'),
        // Angstrom sign -> 'å'
        '\u{212B}' => out.push('\u{00E5}'),
        // Latin small letter n preceded by apostrophe
        '\u{0149}' => out.push_str("\u{02BC}n"),
        // Latin small letter j with caron
        '\u{01F0}' => out.push_str("j\u{030C}"),
        // Greek iota/upsilon with dialytika and tonos
        '\u{0390}' => out.push_str("\u{03B9}\u{0308}\u{0301}"),
        '\u{03B0}' => out.push_str("\u{03C5}\u{0308}\u{0301}"),
        // Micro sign -> Greek small letter mu
        '\u{00B5}' => out.push('\u{03BC}'),
        // Greek beta/theta/phi/pi/kappa/rho/epsilon symbols
        '\u{03D0}' => out.push('\u{03B2}'),
        '\u{03D1}' => out.push('\u{03B8}'),
        '\u{03D5}' => out.push('\u{03C6}'),
        '\u{03D6}' => out.push('\u{03C0}'),
        '\u{03F0}' => out.push('\u{03BA}'),
        '\u{03F1}' => out.push('\u{03C1}'),
        '\u{03F5}' => out.push('\u{03B5}'),
        // Latin ligatures
        '\u{FB00}' => out.push_str("ff"),
        '\u{FB01}' => out.push_str("fi"),
        '\u{FB02}' => out.push_str("fl"),
        '\u{FB03}' => out.push_str("ffi"),
        '\u{FB04}' => out.push_str("ffl"),
        '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
        // Latin titlecase digraphs -> lowercase digraph
        '\u{01C4}' | '\u{01C5}' => out.push('\u{01C6}'),
        '\u{01C7}' | '\u{01C8}' => out.push('\u{01C9}'),
        '\u{01CA}' | '\u{01CB}' => out.push('\u{01CC}'),
        '\u{01F1}' | '\u{01F2}' => out.push('\u{01F3}'),
        // Other multi-char Unicode casefolds
        '\u{0587}' => out.push_str("\u{0565}\u{0582}"),
        '\u{1E96}' => out.push_str("h\u{0331}"),
        '\u{1E97}' => out.push_str("t\u{0308}"),
        '\u{1E98}' => out.push_str("w\u{030A}"),
        '\u{1E99}' => out.push_str("y\u{030A}"),
        '\u{1E9A}' => out.push_str("a\u{02BE}"),
        '\u{1E9B}' => out.push('\u{1E61}'),
        other => {
            for lc in other.to_lowercase() {
                out.push(lc);
            }
        }
    }
}

/// Fold `text` using Unicode caseless folding and return `(folded, origin)`.
///
/// `origin[i]` gives the character index in `text` that produced the `i`-th character of `folded`.
/// Turkish `İ` (U+0130) folds to `'i'`, and any combining dot above (`U+0307`) immediately
/// following a folded `'i'` is dropped so `İ`, `i\u{0307}`, and `i` all fold identically.
#[must_use]
pub fn fold_with_origin(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.chars().count());
    let mut scratch = String::with_capacity(8);

    for (src_idx, ch) in text.chars().enumerate() {
        if ch == COMBINING_DOT_ABOVE && folded.ends_with('i') {
            continue;
        }
        scratch.clear();
        casefold_char(ch, &mut scratch);
        for fc in scratch.chars() {
            if fc == COMBINING_DOT_ABOVE && folded.ends_with('i') {
                continue;
            }
            folded.push(fc);
            origin.push(src_idx);
        }
    }

    (folded, origin)
}

/// Convenience caseless fold string matching [`fold_with_origin`].
#[must_use]
pub fn fold_str(text: &str) -> String {
    fold_with_origin(text).0
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Replace whole-word occurrences of `rules` (`[(term, replacement), ...]`) in a single pass.
///
/// Rules:
/// - Both `text` and `rules` are matched using [`fold_with_origin`].
/// - Later rules with the same folded key overwrite earlier ones (matching Python `dict(rules)`).
/// - Longest folded key wins at any match position.
/// - Whole-word boundary check: neither side adjacent to a word character (`\w`) when matching.
/// - Origin-boundary check: skips any match that starts or ends inside a single source character
///   that expanded into multiple folded characters (for example, matching `"fi"` inside `"ﬁ"`).
#[must_use]
pub fn replace_terms(text: &str, rules: &[(&str, &str)]) -> String {
    if text.is_empty() || rules.is_empty() {
        return text.to_owned();
    }

    // Preserve dict semantics: later entry for the same folded key overwrites earlier.
    let mut folded_rules: HashMap<String, String> = HashMap::new();
    for &(term, replacement) in rules {
        let key = fold_str(term);
        if key.is_empty() {
            continue;
        }
        folded_rules.insert(key, replacement.to_owned());
    }
    if folded_rules.is_empty() {
        return text.to_owned();
    }

    let mut keys: Vec<String> = folded_rules.keys().cloned().collect();
    keys.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| b.len().cmp(&a.len()))
            .then_with(|| a.cmp(b))
    });

    let pattern = keys
        .iter()
        .map(|k| regex::escape(k))
        .collect::<Vec<_>>()
        .join("|");
    let Ok(regex) = Regex::new(&pattern) else {
        return text.to_owned();
    };

    let (folded, origin) = fold_with_origin(text);
    if folded.is_empty() {
        return text.to_owned();
    }

    // Map byte offsets in `folded` -> char index in `folded`, and char index in `text` -> byte offset.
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
            // Advance by one char to prevent infinite loop.
            let next_byte = folded[m_start_byte..]
                .chars()
                .next()
                .map_or(folded.len(), |c| m_start_byte + c.len_utf8());
            folded_cursor_byte = next_byte;
            continue;
        }

        // Whole-word guard on folded text: (?<!\w) ... (?!\w).
        let left_word_ok = start_ci == 0 || !is_word_char(folded_chars[start_ci - 1]);
        let right_word_ok = end_ci >= folded_char_len || !is_word_char(folded_chars[end_ci]);

        // Origin-split guard: cannot start or end in the middle of a multi-char folded source char.
        let orig_start_char = origin[start_ci];
        let orig_last_char = origin[end_ci - 1];
        let split_start = start_ci > 0 && origin[start_ci - 1] == orig_start_char;
        let split_end = end_ci < folded_char_len && origin[end_ci] == orig_last_char;

        if left_word_ok
            && right_word_ok
            && !split_start
            && !split_end
            && let Some(replacement) = folded_rules.get(mat.as_str())
        {
            // Include any trailing combining dot above dropped right after the last matched char.
            let mut orig_end_char = orig_last_char + 1;
            while orig_end_char < orig_chars.len()
                && orig_chars[orig_end_char] == COMBINING_DOT_ABOVE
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

        // Advance past the start of this rejected match by one folded character.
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
