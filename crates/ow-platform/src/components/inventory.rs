//! Inspect managed native runtimes without loading executable code.
use super::{COMPONENT_MANIFEST_FILE, ComponentStore, describe_staged_change};
use ow_core::{ComponentInfo, ComponentPlatformEntry, ComponentState};
use std::path::Path;

impl ComponentStore {
    /// Only replace an existing directory if it has an OpenWhisper install marker.
    /// Linked runtimes and unmarked external copies stay under their owner's control.
    fn unmanaged(&self, id: &str) -> bool {
        let dir = self.component_dir(id);
        if let Ok(metadata) = dir.symlink_metadata() {
            if !metadata.is_dir() || metadata.is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const REPARSE_POINT: u32 = 0x400;
                if metadata.file_attributes() & REPARSE_POINT != 0 {
                    return true;
                }
            }
            if !self.is_installed(id) && !dir.join(COMPONENT_MANIFEST_FILE).is_file() {
                return true;
            }
        }
        false
    }

    /// Called by the desktop before starting either an installation or removal.
    pub fn check_runtime_change(&self, entry: &ComponentPlatformEntry) -> Result<(), &'static str> {
        let id = entry.component_id;
        if let Some(reason) = describe_staged_change(self.staged_change(id)) {
            return Err(reason);
        }
        if self.unmanaged(id) {
            return Err("This runtime folder is managed outside RustyWhisper.");
        }
        Ok(())
    }

    /// The engine supplies a cheap platform-specific library probe, without DLL loading.
    pub fn inspect_runtime(
        &self,
        entry: &ComponentPlatformEntry,
        external: bool,
        has_library: impl FnOnce(&Path) -> bool,
    ) -> ComponentInfo {
        use ComponentState::*;
        let id = entry.component_id;
        let dir = self.component_dir(id);
        let staged = self.staged_change(id);
        let unmanaged = self.unmanaged(id);
        let manifest = (!unmanaged).then(|| self.read_manifest(id)).flatten();
        let (state, reason) = if let Some(reason) = describe_staged_change(staged) {
            (NotInstalled, reason.to_string())
        } else if unmanaged {
            if has_library(&dir) {
                (
                    External,
                    "An existing runtime is available in this folder.".into(),
                )
            } else {
                (
                    NotInstalled,
                    "An unmanaged folder occupies the install location.".into(),
                )
            }
        } else if !dir.exists() {
            if external {
                (
                    External,
                    "Using the runtime folder selected in your settings.".into(),
                )
            } else {
                (NotInstalled, String::new())
            }
        } else if !self.is_installed(id) {
            (Broken, "The previous installation did not finish.".into())
        } else if let Some(m) = &manifest {
            if m.component_id != id || m.version.is_empty() {
                (
                    Broken,
                    "The installed manifest does not identify this runtime.".into(),
                )
            } else if m.platform != entry.platform.as_str()
                || m.component_api != entry.component_api
            {
                (
                    Incompatible,
                    "This runtime is for a different platform or component API.".into(),
                )
            } else if !has_library(&dir) {
                (Broken, "A required native library is missing.".into())
            } else if m.version != entry.version
                || m.archive_sha256.as_ref().is_some_and(|sha| {
                    !entry
                        .archives
                        .iter()
                        .any(|a| a.sha256.eq_ignore_ascii_case(sha))
                })
            {
                (
                    UpdateAvailable,
                    format!("Version {} is available.", entry.version),
                )
            } else {
                (Installed, String::new())
            }
        } else {
            (
                Broken,
                "The installed manifest is missing or invalid.".into(),
            )
        };
        ComponentInfo {
            component_id: id.into(),
            display_name: entry.display_name.into(),
            summary: entry.summary.into(),
            state,
            installed_version: manifest.map(|m| m.version),
            available_version: entry.is_published().then(|| entry.version.into()),
            download_bytes: entry.download_bytes(),
            install_bytes: entry.install_bytes,
            reason,
            staged,
        }
    }
}
