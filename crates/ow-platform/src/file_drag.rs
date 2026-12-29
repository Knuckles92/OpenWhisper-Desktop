//! Send one saved document to an external drop target as a copy.
use std::path::Path;

use crate::{PlatformError, PlatformResult};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::drag_file;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::drag_file;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::drag_file;

fn validate_file(path: &Path) -> PlatformResult<()> {
    if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
        return Err(PlatformError::InvalidInput(
            "Choose a saved file to drag.".into(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_existing_regular_files_can_be_dragged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Meeting draft #1.pdf");
        assert!(validate_file(Path::new("relative.pdf")).is_err());
        assert!(validate_file(dir.path()).is_err());
        assert!(validate_file(&path).is_err());
        std::fs::write(&path, b"My file").unwrap();
        validate_file(&path).unwrap();
        #[cfg(unix)]
        {
            let link = dir.path().join("alias.pdf");
            std::os::unix::fs::symlink(path, &link).unwrap();
            assert!(validate_file(&link).is_err());
        }
    }
}
