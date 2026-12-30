//! Save a complete desktop export to the destination approved in the native picker.
use std::{io::Write, path::Path};

pub fn save_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = path.parent().ok_or("Select a file to save.")?;
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// The renderer can suggest a timestamp and preview, never a path or arbitrary suffix.
#[derive(Debug, serde::Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct HistoryDocument {
    pub stem: String,
    pub content: String,
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HistoryFormat {
    Txt,
    Md,
    Json,
    Csv,
    Srt,
    Vtt,
}

impl HistoryFormat {
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Md => "md",
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
        }
    }
}

/// Use exclusive publication even for files written by simultaneous exports.
pub fn save_history_folder(
    folder: &Path,
    format: HistoryFormat,
    docs: &[HistoryDocument],
) -> Result<(), String> {
    if docs.is_empty()
        || docs.iter().any(|doc| {
            let stem = &doc.stem;
            !(stem.starts_with("unknown_date") || stem.starts_with(|c: char| c.is_ascii_digit()))
                || stem.len() > 240
                || !stem
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_.".contains(c))
        })
    {
        return Err("Invalid History export filename.".into());
    }
    let extension = format.extension();
    let mut suffixes = std::collections::HashMap::new();
    for doc in docs {
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        file.write_all(doc.content.as_bytes())
            .map_err(|e| e.to_string())?;
        let suffix = suffixes.entry(&doc.stem).or_insert(1usize);
        loop {
            let name = if *suffix == 1 {
                format!("{}.{}", doc.stem, extension)
            } else {
                format!("{}-{}.{}", doc.stem, suffix, extension)
            };
            *suffix += 1;
            match file.persist_noclobber(folder.join(name)) {
                Ok(_) => break,
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => file = e.file,
                Err(e) => return Err(e.error.to_string()),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_only_the_selected_file_and_cleans_up_failed_saves() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("image.png");
        save_file(&file, b"first").unwrap();
        save_file(&file, b"replacement").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"replacement");
        let sub = root.path().join("folder");
        std::fs::create_dir(&sub).unwrap();
        assert!(save_file(&sub, b"invalid destination").is_err());
        assert!(sub.is_dir());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn history_folder_export_keeps_existing_files_and_disambiguates_within_the_batch() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let stem = "20260405_230000_Café";
        std::fs::write(folder.join(format!("{stem}.md")), "original").unwrap();
        let docs = ["first", "second"].map(|content| HistoryDocument {
            stem: stem.into(),
            content: content.into(),
        });
        save_history_folder(folder, HistoryFormat::Md, &docs).unwrap();
        for (suffix, text) in [("", "original"), ("-2", "first"), ("-3", "second")] {
            let path = folder.join(format!("{stem}{suffix}.md"));
            assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        }
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 3);
    }

    #[test]
    fn validates_all_history_names_before_writing() {
        let root = tempfile::tempdir().unwrap();
        for invalid in ["../outside", "1/sub", "2\\sub", "1:stream", "NUL", ""] {
            let docs = ["unknown_date", invalid].map(|stem| HistoryDocument {
                stem: stem.into(),
                content: "secret".into(),
            });
            assert!(save_history_folder(root.path(), HistoryFormat::Json, &docs).is_err());
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        }
        assert!(serde_json::from_str::<HistoryFormat>(r#""exe""#).is_err());
    }
}
