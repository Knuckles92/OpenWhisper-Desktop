//! Counting words the same way everywhere.

/// Returns `true` if `ch` is a CJK ideograph or Japanese kana character.
///
/// Chinese and Japanese are written without spaces, so each CJK character is
/// counted as an individual word (matching OpenWhisper's `dictation_stats.py`).
#[must_use]
pub fn is_cjk_char(ch: char) -> bool {
    let cp = ch as u32;
    (0x3040..=0x30FF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
}

/// Count words in `text` using OpenWhisper's CJK-aware tokenization rules.
///
/// Runs of non-whitespace characters containing at least one alphanumeric/word
/// character count as one word; each Hiragana, Katakana, or CJK ideograph
/// counts as one word.
#[must_use]
pub fn count_words(text: &str) -> i64 {
    let chars: Vec<char> = text.chars().collect();
    let mut count: i64 = 0;
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if is_cjk_char(ch) {
            count += 1;
            idx += 1;
        } else if ch.is_whitespace() {
            idx += 1;
        } else {
            let mut has_word_char = false;
            while idx < chars.len() && !chars[idx].is_whitespace() && !is_cjk_char(chars[idx]) {
                if chars[idx].is_alphanumeric() || chars[idx] == '_' {
                    has_word_char = true;
                }
                idx += 1;
            }
            if has_word_char {
                count += 1;
            }
        }
    }
    count
}

/// Texts longer than this are not compared: it would take too long to be worth it.
const MAX_COMPARED_WORDS: usize = 5_000;

/// About how many words changed from `before` to `after`.
#[must_use]
pub fn words_edited(before: &str, after: &str) -> i64 {
    let old: Vec<&str> = before.split_whitespace().collect();
    let new: Vec<&str> = after.split_whitespace().collect();
    if old == new || old.len().max(new.len()) > MAX_COMPARED_WORDS {
        return 0;
    }
    // Words kept, in order (the longest common subsequence).
    let mut kept = vec![0usize; new.len() + 1];
    for word in &old {
        let mut corner = 0;
        for (at, other) in new.iter().enumerate() {
            let above = kept[at + 1];
            kept[at + 1] = if word == other {
                corner + 1
            } else {
                above.max(kept[at])
            };
            corner = above;
        }
    }
    (old.len().max(new.len()) - kept[new.len()]) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_count_changed_added_and_removed_words() {
        assert_eq!(words_edited("so i think we go", "So I think we go."), 3);
        assert_eq!(words_edited("um we should go", "we should go"), 1);
        assert_eq!(words_edited("we go", "we should really go"), 2);
        assert_eq!(words_edited("same words", "same  words"), 0);
    }
}
