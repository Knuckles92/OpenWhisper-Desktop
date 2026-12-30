//! Read-only local cache discovery. Never execute files or follow linked
//! directories. Snapshot file links are fine and are deduplicated by target.
use super::{ModelInspection, inspect};
use ow_core::{AppSettings, custom_speech};
use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

#[must_use]
pub fn cache_roots() -> Vec<PathBuf> {
    let var = |name| {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let Some(home) = var("USERPROFILE").or_else(|| var("HOME")) else {
        return Vec::new();
    };
    let cache = home.join(".cache");
    let mut roots = vec![
        var("HF_HUB_CACHE")
            .or_else(|| var("HUGGINGFACE_HUB_CACHE"))
            .unwrap_or_else(|| {
                var("HF_HOME")
                    .unwrap_or_else(|| cache.join("huggingface"))
                    .join("hub")
            }),
        cache.join("transcribe.cpp"),
        cache.join("moonshine_voice"),
        cache.join("nemo-speech"),
        cache.join("nemo"),
    ];
    if cfg!(windows) {
        for root in [var("APPDATA"), var("LOCALAPPDATA")].into_iter().flatten() {
            roots.push(root.join("com.pais.handy/models"));
        }
        if let Some(root) = var("LOCALAPPDATA") {
            roots.push(root.join("transcribe.cpp/models"));
            roots.push(root.join("moonshine_voice"));
        }
    } else if cfg!(target_os = "macos") {
        roots.push(home.join("Library/Application Support/com.pais.handy/models"));
    } else {
        let data = var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        roots.push(data.join("handy/models"));
        roots.push(data.join("com.pais.handy/models"));
    }
    roots
}

fn id(path: &str) -> String {
    let text = path.strip_prefix(r"\\?\").unwrap_or(path);
    format!("path:{}", text.to_lowercase())
}

pub fn dismiss(settings: &mut AppSettings, paths: &[String]) {
    let mut ids: Vec<String> = settings
        .extra
        .get("dismissed_import_models")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    for path in paths {
        let key = id(path);
        if !ids.contains(&key) {
            ids.push(key);
        }
    }
    settings
        .extra
        .insert("dismissed_import_models".into(), serde_json::json!(ids));
}

#[must_use]
pub fn scan(
    settings: &AppSettings,
    managed: &Path,
    roots: &[PathBuf],
    unseen_only: bool,
) -> Vec<ModelInspection> {
    let managed = managed
        .canonicalize()
        .unwrap_or_else(|_| managed.to_owned());
    let mut visited: HashSet<PathBuf> = custom_speech::registered(settings)
        .filter_map(|m| Path::new(&m.path).canonicalize().ok())
        .collect();
    let dismissed: HashSet<&str> = settings
        .extra
        .get("dismissed_import_models")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let mut pending: Vec<_> = roots.iter().map(|root| (root.clone(), 0)).collect();
    let mut found = Vec::new();
    while let Some((dir, depth)) = pending.pop() {
        let Ok(children) = dir.read_dir() else {
            continue;
        };
        for entry in children.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if depth < 4 && path != managed && !path.is_symlink() {
                    pending.push((path, depth + 1));
                }
                continue;
            }
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
            {
                continue;
            }
            let Ok(target) = path.canonicalize() else {
                continue;
            };
            if target.starts_with(&managed) || !visited.insert(target.clone()) {
                continue;
            }
            if unseen_only
                && [target.as_path(), path.as_path()]
                    .iter()
                    .any(|p| dismissed.contains(id(&p.to_string_lossy()).as_str()))
            {
                continue;
            }
            if let Ok(info) = inspect(&path, false) {
                found.push(info);
            }
        }
    }
    found.sort_by(|a, b| a.label.cmp(&b.label).then(a.path.cmp(&b.path)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn dismissing_a_cache_candidate_does_not_hide_it_from_manual_import() {
        let root = tempfile::tempdir().unwrap();
        let managed = root.path().join("managed");
        fs::create_dir_all(&managed).unwrap();
        let mut bytes = b"GGUF".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        bytes.extend(0u64.to_le_bytes());
        fs::write(managed.join("owned.gguf"), &bytes).unwrap();
        fs::write(root.path().join("outside.gguf"), &bytes).unwrap();
        fs::write(root.path().join("bad.gguf"), b"bad").unwrap();
        let roots = [root.path().to_owned(), root.path().to_owned()];
        let mut settings = AppSettings::default();
        let candidates = scan(&settings, &managed, &roots, true);
        assert_eq!(candidates.len(), 1);
        let path = candidates[0].path.clone();
        dismiss(&mut settings, std::slice::from_ref(&path));
        assert!(scan(&settings, &managed, &roots, true).is_empty());
        assert_eq!(scan(&settings, &managed, &roots, false).len(), 1);
        custom_speech::register(
            &mut settings,
            custom_speech::CustomSpeechModel {
                path,
                label: "Saved".into(),
                backend: "parakeet".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(scan(&settings, &managed, &roots, false).is_empty());
    }
}
