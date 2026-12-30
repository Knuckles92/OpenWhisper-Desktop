//! The current Scratchpad draft is independent of snapshots explicitly saved to History.
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;

pub struct Scratchpad {
    path: PathBuf,
    draft: Mutex<Draft>,
}

#[derive(Default)]
struct Draft {
    pending: Option<String>,
    revision: u64,
}

impl Scratchpad {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            draft: Mutex::default(),
        }
    }

    /// None means a profile with no draft. An intentionally cleared note is Some("").
    pub fn load(&self) -> io::Result<Option<String>> {
        let draft = self
            .draft
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if draft.pending.is_some() {
            return Ok(draft.pending.clone());
        }
        match self.path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::other("Invalid Scratchpad file."));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            _ => {}
        }
        let bytes = std::fs::read(&self.path)?;
        Ok(Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n")))
    }

    pub fn edit(&self, text: String) -> u64 {
        let mut draft = self
            .draft
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        draft.revision = draft.revision.wrapping_add(1);
        draft.pending = Some(text);
        draft.revision
    }

    /// A delayed save may only publish the revision that scheduled it. Close,
    /// shutdown and backup always flush the latest draft. Failed saves are retryable.
    pub fn flush(&self, revision: Option<u64>) -> io::Result<()> {
        let mut draft = self
            .draft
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if revision.is_some_and(|r| r != draft.revision) {
            return Ok(());
        }
        let Some(text) = draft.pending.as_ref() else {
            return Ok(());
        };
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Missing profile folder."))?;
        std::fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(text.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path).map_err(|e| e.error)?;
        draft.pending = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_notes_edits_and_clear_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratchpad.txt");
        let pad = Scratchpad::new(path.clone());
        assert_eq!(pad.load().unwrap(), None);
        std::fs::write(&path, "First\r\nSecond").unwrap();
        assert_eq!(pad.load().unwrap().as_deref(), Some("First\nSecond"));
        let old = pad.edit("stale".into());
        let new = pad.edit("中文 🎤".into());
        pad.flush(Some(old)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "First\r\nSecond");
        pad.flush(Some(new)).unwrap();
        assert_eq!(
            Scratchpad::new(path.clone()).load().unwrap().as_deref(),
            Some("中文 🎤")
        );
        pad.edit(String::new());
        pad.flush(None).unwrap();
        assert_eq!(Scratchpad::new(path).load().unwrap().as_deref(), Some(""));
    }

    #[test]
    fn failed_publish_retains_the_latest_edit_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratchpad.txt");
        std::fs::create_dir(&path).unwrap();
        let pad = Scratchpad::new(path.clone());
        assert!(pad.load().is_err());
        pad.edit("Not lost".into());
        assert!(pad.flush(None).is_err());
        assert_eq!(pad.load().unwrap().as_deref(), Some("Not lost"));
        std::fs::remove_dir(&path).unwrap();
        pad.flush(None).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "Not lost");
    }
}
