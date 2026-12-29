//! The edition belongs to the installed application. Never derive it from
//! imported preferences or a release channel.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;

pub const EDITION_FILE: &str = "edition.json";
pub const CLIENT_SPEECH_HINT: &str = "OpenWhisper Client needs a paired computer or a speech API. Choose a recording engine in Settings.";
const MAX_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    #[default]
    Full,
    Client,
}

#[derive(Deserialize)]
struct Marker {
    schema_version: u32,
    edition: Edition,
}

impl Edition {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "full" => Some(Self::Full),
            "client" => Some(Self::Client),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Client => "client",
        }
    }

    #[must_use]
    pub const fn artifact_prefix(self) -> &'static str {
        match self {
            Self::Full => "OpenWhisper",
            Self::Client => "OpenWhisper-Client",
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let marker: Marker = serde_json::from_slice(bytes)
            .map_err(|_| "Invalid OpenWhisper edition.json".to_owned())?;
        if bytes.len() as u64 > MAX_BYTES || marker.schema_version != 1 {
            return Err("Unsupported OpenWhisper edition.json".into());
        }
        Ok(marker.edition)
    }

    /// Windows and Linux keep the marker beside the executables. The macOS
    /// application seals non-code files under Contents/Resources.
    pub fn read(dir: &Path) -> Result<Option<Self>, String> {
        let path = if dir.ends_with("Contents/MacOS") {
            dir.with_file_name("Resources").join(EDITION_FILE)
        } else {
            dir.join(EDITION_FILE)
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("Cannot inspect edition.json. {e}")),
        };
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return Err("Invalid OpenWhisper edition.json".into());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("Cannot read edition.json. {e}"))?;
        Self::decode(&bytes).map(Some)
    }

    /// Existing installations without a marker predate the Client edition.
    pub fn installed(dir: &Path) -> Result<Self, String> {
        Ok(Self::read(dir)?.unwrap_or_default())
    }
}

/// Development overrides are only for unmarked source builds. A packaged
/// Client cannot be promoted or switched to a different update by the environment.
pub fn current() -> Result<Edition, String> {
    static MARKER: OnceLock<Result<Option<Edition>, String>> = OnceLock::new();
    let marker = MARKER
        .get_or_init(|| {
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            Edition::read(executable.parent().ok_or("Missing application folder")?)
        })
        .clone()?;
    Ok(marker
        .or_else(|| {
            std::env::var("OPENWHISPER_EDITION")
                .ok()
                .and_then(|s| Edition::parse(&s))
        })
        .unwrap_or_default())
}

#[must_use]
pub fn client_only() -> bool {
    current() != Ok(Edition::Full)
}

/// Applies to both dictation and the independently selected meeting runtime.
pub fn require_local_speech() -> Result<(), String> {
    match current()? {
        Edition::Client => Err(CLIENT_SPEECH_HINT.into()),
        Edition::Full => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_client_and_sealed_bundle_markers_and_rejects_invalid_editions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(Edition::installed(root), Ok(Edition::Full));
        let client = br#"{"schema_version":1,"edition":"client"}"#;
        std::fs::write(root.join(EDITION_FILE), client).unwrap();
        assert_eq!(Edition::installed(root), Ok(Edition::Client));
        let resources = root.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(resources.join(EDITION_FILE), client).unwrap();
        assert_eq!(
            Edition::installed(&root.join("Contents/MacOS")),
            Ok(Edition::Client)
        );
        for invalid in [
            r#"{"edition":"client"}"#,
            r#"{"schema_version":1,"edition":"other"}"#,
            r#"{"schema_version":2,"edition":"full"}"#,
        ] {
            std::fs::write(root.join(EDITION_FILE), invalid).unwrap();
            assert!(Edition::installed(root).is_err());
        }
        assert_eq!(Edition::parse(" Client "), Some(Edition::Client));
    }
}
