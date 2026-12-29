//! Match Windows executables, macOS bundle IDs and Linux window classes
//! the same way for automatic selection and duplicate assignments.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::text::vocabulary::fold_str;

// Exact IDs are shared with the writing style picker. Index them once
// because profile overlap checks walk every known executable.
static APP_NAMES: LazyLock<HashMap<&str, String>> = LazyLock::new(|| {
    crate::text::app_styles::BUILTIN_APP_CATALOG
        .iter()
        .map(|app| (app.pattern, key(app.display_name)))
        .collect()
});

pub(in crate::text) fn key(text: &str) -> String {
    let text = text.trim();
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        fold_str(text)
    }
}

fn app_keys(id: &str) -> [String; 3] {
    let stem = [".exe", ".app", ".bin"]
        .into_iter()
        .find_map(|suffix| id.strip_suffix(suffix))
        .unwrap_or(id);
    let name = match APP_NAMES.get(id) {
        Some(name) => name.clone(),
        None => {
            let last = if stem.contains(' ') {
                stem
            } else {
                stem.rsplit('.').next().unwrap_or(stem)
            };
            last.split(['_', '-'])
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned()
        }
    };
    [id.to_owned(), stem.to_owned(), name]
}

pub(in crate::text) fn focused_app(id: &str, name: &str) -> HashSet<String> {
    let mut keys = HashSet::from(app_keys(&key(id)));
    keys.insert(key(name));
    keys.remove("");
    keys
}

/// Existing targets conflict only if a single window could match both.
/// Check custom IDs in both directions as well as the known application IDs.
pub(super) fn overlapping<'a>(
    targets: &[String],
    assigned: impl Iterator<Item = &'a String>,
) -> HashSet<String> {
    let requested: HashSet<_> = targets
        .iter()
        .map(|s| key(s))
        .filter(|s| !s.is_empty())
        .collect();
    if requested.is_empty() {
        return HashSet::new();
    }
    let existing: HashSet<_> = assigned.map(|s| key(s)).collect();
    if existing.is_empty() {
        return HashSet::new();
    }
    let mut conflicts = HashSet::new();
    let candidates = requested
        .iter()
        .chain(&existing)
        .map(String::as_str)
        .chain(APP_NAMES.keys().copied());
    for id in candidates {
        let keys = app_keys(id);
        if keys.iter().any(|k| requested.contains(k)) {
            conflicts.extend(keys.into_iter().filter(|k| existing.contains(k)));
        }
    }
    conflicts
}
