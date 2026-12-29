//! Metadata for the Downloads inventory. Never load a recognizer or enumerate
//! unrelated files in a user-selected parent directory.
use std::path::{Path, PathBuf};

use ow_core::{catalog, custom_speech, settings::AppSettings};

/// Count catalog files present on disk. Partial downloads and unrelated
/// files don't turn a model into an installed entry. Integrity verification
/// remains the responsibility of the installer and loader.
pub fn installed_bytes(directory: &Path, model: &catalog::SpeechModelDescriptor) -> Option<u64> {
    let mut total = 0;
    let mut installed = false;
    for file in model.artifacts {
        if let Ok(meta) = directory.join(file.name).metadata()
            && meta.is_file()
        {
            total += meta.len();
            installed |= file.name.ends_with(".gguf") && meta.len() == file.size_bytes;
        }
    }
    installed.then_some(total)
}

/// Only a catalog ID or an existing profile registration can select a folder.
pub fn folder(root: &Path, settings: &AppSettings, id: Option<&str>) -> Result<PathBuf, String> {
    if let Some(id) = id {
        if let Some(model) = custom_speech::find(settings, id) {
            let path = Path::new(&model.path);
            return path
                .parent()
                .filter(|parent| parent.is_absolute() && parent.is_dir())
                .map(Path::to_owned)
                .ok_or_else(|| "This model's folder is unavailable.".to_owned());
        }
        if catalog::find_speech_model(id).is_none() {
            return Err("This model is no longer in the catalog.".into());
        }
    }
    std::fs::create_dir_all(root)
        .map_err(|err| format!("Could not create the models folder. {err}"))?;
    Ok(root.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn inventory_uses_present_artifacts_without_counting_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        let model = catalog::SpeechModelDescriptor {
            artifacts: &[
                catalog::ModelArtifact {
                    name: "tiny.gguf",
                    url: "",
                    sha256: "",
                    size_bytes: 8,
                },
                catalog::ModelArtifact {
                    name: "config.json",
                    url: "",
                    sha256: "",
                    size_bytes: 80,
                },
            ],
            ..catalog::SPEECH_MODELS[0]
        };
        fs::write(root.path().join("tiny.gguf"), b"partial").unwrap();
        assert_eq!(installed_bytes(root.path(), &model), None);
        fs::write(root.path().join("tiny.gguf"), b"complete").unwrap();
        fs::write(root.path().join("other.gguf"), b"unrelated").unwrap();
        assert_eq!(installed_bytes(root.path(), &model), Some(8));
        fs::write(root.path().join("config.json"), b"{}").unwrap();
        assert_eq!(installed_bytes(root.path(), &model), Some(10));
    }

    #[test]
    fn open_folder_resolves_ids_and_never_joins_path_input() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("speech-models");
        let settings = AppSettings::default();
        assert!(folder(&root, &settings, Some("../outside")).is_err());
        assert!(!root.exists());
        let known = catalog::SPEECH_MODELS[0].key;
        assert_eq!(folder(&root, &settings, Some(known)).unwrap(), root);
        assert!(root.is_dir());
        assert_eq!(folder(&root, &settings, None).unwrap(), root);
    }
}
