//! Desktop edition selection. The install directory belongs to the running
//! executable. A restored profile must never select the installed edition.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "edition.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edition {
    #[default]
    Full,
    Client,
}

impl Edition {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "full" => Some(Self::Full),
            "client" => Some(Self::Client),
            _ => None,
        }
    }

    #[must_use]
    pub fn read_manifest(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(dir.join(MANIFEST)).ok()?;
        let data: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        Self::parse(data.get("edition")?.as_str()?)
    }

    /// Write a schema-1 manifest for a staged installer. A partial write
    /// never replaces the previous edition on an interrupted build.
    pub fn write_manifest(self, dir: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(MANIFEST);
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        let name = match self {
            Self::Full => "full",
            Self::Client => "client",
        };
        writeln!(
            temp,
            "{{\n  \"edition\": \"{name}\",\n  \"schema_version\": 1\n}}"
        )?;
        temp.persist(&path)?;
        Ok(path)
    }

    #[must_use]
    pub fn resolve(override_value: Option<&str>, install_dir: &Path) -> Self {
        override_value
            .and_then(Self::parse)
            .or_else(|| Self::read_manifest(install_dir))
            .or_else(|| Self::read_manifest(&install_dir.join("resources")))
            .or_else(|| Self::read_manifest(&install_dir.join("_internal")))
            .or_else(|| match install_dir.file_name()?.to_str()? {
                "MacOS" => Self::read_manifest(&install_dir.parent()?.join("Resources")),
                "bin" => Self::read_manifest(&install_dir.parent()?.join("lib/openwhisper")),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub fn installed(install_dir: &Path) -> Self {
        Self::resolve(
            std::env::var("OPENWHISPER_EDITION").ok().as_deref(),
            install_dir,
        )
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "RustyWhisper",
            Self::Client => "RustyWhisper Client",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_and_manifests_follow_the_python_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("install");
        assert_eq!(Edition::resolve(None, &dir), Edition::Full);
        let path = Edition::Client.write_manifest(&dir).unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            data,
            serde_json::json!({"edition":"client","schema_version":1})
        );
        assert_eq!(Edition::resolve(None, &dir).label(), "RustyWhisper Client");
        assert_eq!(Edition::resolve(Some("  Full "), &dir), Edition::Full);
        assert_eq!(Edition::resolve(Some("invalid"), &dir), Edition::Client);
        Edition::Full.write_manifest(&dir).unwrap();
        assert_eq!(Edition::resolve(Some("  ClIeNt  "), &dir), Edition::Client);
        for invalid in [
            b"[]".as_slice(),
            b"{\"edition\":4}",
            b"{\"edition\":\"pro\"}",
            b"{",
            &[0xff],
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert_eq!(Edition::read_manifest(&dir), None);
            assert_eq!(Edition::resolve(None, &dir), Edition::Full);
        }
    }

    #[test]
    fn bundled_installs_resolve_against_the_executable_directory() {
        let temp = tempfile::tempdir().unwrap();
        for (exe, bundle) in [
            ("win", "win/resources"),
            ("frozen", "frozen/_internal"),
            ("Contents/MacOS", "Contents/Resources"),
            ("usr/bin", "usr/lib/openwhisper"),
        ] {
            let dir = temp.path().join(exe);
            Edition::Client
                .write_manifest(&temp.path().join(bundle))
                .unwrap();
            assert_eq!(Edition::resolve(None, &dir), Edition::Client);
            Edition::Full.write_manifest(&dir).unwrap();
            assert_eq!(Edition::resolve(None, &dir), Edition::Full);
        }
    }
}
