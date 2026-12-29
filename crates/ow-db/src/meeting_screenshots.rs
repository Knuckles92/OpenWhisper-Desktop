//! A recording may have stayed behind when the user changed save folders.
//! Only the persisted local recording directory is authoritative.
use crate::backup::{is_regular_file, is_symlink_or_reparse};
use crate::meetings::Meeting;
use ow_core::meeting_screenshots::{HEADER_BYTES, MeetingScreenshot, valid_header};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub fn local_spool(meeting: &Meeting) -> Option<&Path> {
    let dir = Path::new(meeting.spool_dir.as_deref()?);
    let name = dir.file_name()?.to_str()?;
    // Python names its recording directory after the first 12 ID characters.
    if crate::host_index::origin(meeting.metadata_json.as_deref()).is_some()
        || (name != meeting.id && Some(name) != meeting.id.get(..12))
        || !ow_core::host_records::valid_record_id(&meeting.id)
        || !dir.is_absolute()
        || dir.components().any(|part| part == Component::ParentDir)
        || is_symlink_or_reparse(dir)
        || is_symlink_or_reparse(dir.parent()?)
        || !dir.is_dir()
        || dir.join(".deleted").try_exists().unwrap_or(true)
    {
        return None;
    }
    Some(dir)
}

pub fn files(meeting: &Meeting) -> Vec<PathBuf> {
    let Some(entries) = local_spool(meeting).and_then(|dir| fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            MeetingScreenshot::parse(entry.file_name().to_str()?)?;
            let path = entry.path();
            if !is_regular_file(&path) {
                return None;
            }
            let mut file = File::open(&path).ok()?;
            let mut header = [0; HEADER_BYTES];
            file.read_exact(&mut header).ok()?;
            valid_header(&header, file.metadata().ok()?.len()).then_some(path)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, MeetingsRepository, NewMeeting};

    #[test]
    fn spool_must_belong_to_this_local_recording_including_python_short_names() {
        let repo = MeetingsRepository::new(Database::in_memory().unwrap());
        let temp = tempfile::tempdir().unwrap();
        let id = "m_1234567890abcd";
        let dir = temp.path().join(&id[..12]);
        fs::create_dir(&dir).unwrap();
        let mut row = repo
            .create(NewMeeting {
                id: Some(id.into()),
                title: "Example".into(),
                spool_dir: Some(dir.display().to_string()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(local_spool(&row), Some(dir.as_path()));
        row.metadata_json = Some(r#"{"origin_device_id":"foreign"}"#.into());
        assert!(local_spool(&row).is_none());
        row.metadata_json = None;
        fs::write(dir.join(".deleted"), b"").unwrap();
        assert!(local_spool(&row).is_none());
        fs::remove_file(dir.join(".deleted")).unwrap();
        row.spool_dir = Some(dir.join("..").join(&id[..12]).display().to_string());
        assert!(local_spool(&row).is_none());
        row.spool_dir = Some(temp.path().display().to_string());
        assert!(local_spool(&row).is_none());
        #[cfg(unix)]
        {
            let link = temp.path().join(id);
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            row.spool_dir = Some(link.display().to_string());
            assert!(local_spool(&row).is_none());
        }
    }
}
