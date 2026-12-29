//! Test eligibility after applying staged restores and before opening SQLite.
use ow_core::identity::AppPaths;
use std::io;

/// Only a definitely empty profile is eligible. Read failures, dangling links
/// and old data whose settings were removed must never trigger first-run setup.
pub fn empty_profile(paths: &AppPaths) -> io::Result<bool> {
    for file in [
        paths.settings_file(),
        paths.database_file(),
        paths.scratchpad_file(),
        paths.data_dir.join("transcription_history.json"),
    ] {
        match file.symlink_metadata() {
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    for dir in [
        &paths.recordings_dir,
        &paths.meetings_dir,
        &paths.walkthroughs_dir,
    ] {
        match dir.read_dir() {
            Ok(mut files) => {
                if files.next().transpose()?.is_some() {
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_core::identity::AppIdentity;

    #[test]
    fn existing_profiles_do_not_need_a_history_row_to_skip_the_invitation() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::for_data_dir(temp.path(), AppIdentity::openwhisper());
        assert!(empty_profile(&paths).unwrap());
        for file in [
            paths.settings_file(),
            paths.database_file(),
            paths.scratchpad_file(),
            paths.data_dir.join("transcription_history.json"),
            paths.meetings_dir.join("meeting.json"),
            paths.recordings_dir.join("take.wav"),
            paths.walkthroughs_dir.join("example"),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            assert!(!empty_profile(&paths).unwrap());
            std::fs::remove_file(file).unwrap();
            assert!(empty_profile(&paths).unwrap());
        }
    }
}
