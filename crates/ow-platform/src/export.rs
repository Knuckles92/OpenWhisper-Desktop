//! Save a complete desktop export to the destination approved in the native picker.
use std::{io::Write, path::Path};

pub fn save_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let folder = path.parent().ok_or("Select a file to save.")?;
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.error.to_string())?;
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
}
