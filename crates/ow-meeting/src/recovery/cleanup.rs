//! Reclaim recordings only on the explicit "clear meetings and recordings" path.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use ow_db::{MeetingsRepository, OriginFilter, storage::MeetingFolders};

use crate::error::MeetingResult;
use crate::playback::plain;
use crate::refinalize::RefinalizeCoordinator;

const KEPT: &str = "openwhisper-kept:";

pub fn delete_meeting_with_recordings(
    folders: &MeetingFolders,
    repo: &MeetingsRepository,
    id: &str,
    dir: Option<&Path>,
    recordings: bool,
) -> MeetingResult<bool> {
    if recordings {
        return super::delete_local_meeting(folders, repo, id, dir);
    }
    let deleted = repo.delete(id)?;
    if deleted && let Some(dir) = dir.filter(|dir| folders.allows(id, dir) && plain(dir, true)) {
        // Recovery already ignores .deleted. Never overwrite an existing
        // file, or let a read-only / disconnected disk block row deletion.
        let mark =
            File::create_new(dir.join(".deleted")).and_then(|mut file| write!(file, "{KEPT}{id}"));
        if let Err(err) = mark {
            tracing::warn!(%err, "Could not mark the retained meeting recording");
        }
    }
    Ok(deleted)
}

fn has_recording(dir: &Path) -> bool {
    [
        "audio.wav",
        "mic_session.wav",
        "loopback_session.wav",
        "session_mic.wav",
        "session_loopback.wav",
    ]
    .iter()
    .any(|name| plain(&dir.join(name), false))
}

fn retired_id(dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_str()?;
    if let Some(suffix) = name.strip_prefix(".deleting-") {
        let age = dir
            .symlink_metadata()
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        if age < Duration::from_secs(3600) {
            return None;
        }
        let (id, token) = suffix.rsplit_once('-').unwrap_or((suffix, suffix));
        // Older Rust builds used just a UUID, Python uses ID-UUID.
        if !(token.len() == 32 || (id.starts_with("m_") && token.len() >= 3))
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || !ow_core::host_records::valid_record_id(id)
            || !(has_recording(dir) || plain(&dir.join("manifest.json"), false))
        {
            return None;
        }
        return Some(id.to_owned());
    }
    let marker = dir.join(".deleted");
    if plain(&marker, false) {
        let mut buf = String::new();
        File::open(marker)
            .ok()?
            .take(128)
            .read_to_string(&mut buf)
            .ok()?;
        let id = buf.strip_prefix(KEPT)?;
        return ow_db::storage::meeting_folder_name(id, name).then(|| id.to_owned());
    }
    // Python kept no marker. Recognize finalized, rowless Python spools
    // only, never a device folder, arbitrary directory or pending PCM tail.
    if name
        .strip_prefix("m_")
        .is_some_and(|id| matches!(id.len(), 10 | 12) && id.bytes().all(|b| b.is_ascii_hexdigit()))
        && has_recording(dir)
        && fs::read_dir(dir).ok()?.all(|entry| {
            entry.is_ok_and(|entry| {
                !entry.file_name().to_string_lossy().ends_with(".pcm")
                    && !entry
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".recovery.json")
                    && entry.file_name() != "manifest.json"
            })
        })
    {
        return Some(name.to_owned());
    }
    None
}

pub(super) fn purge_retired(
    folders: &MeetingFolders,
    repo: &MeetingsRepository,
    jobs: &RefinalizeCoordinator,
) -> MeetingResult<usize> {
    let mut skipped = 0;
    for root in folders.roots() {
        if !plain(root, true) {
            continue;
        }
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(err) => {
                tracing::warn!(%err, "Could not check for retained recordings");
                skipped += 1;
                continue;
            }
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if folders.has_assignment(&dir) || !plain(&dir, true) {
                continue;
            }
            let Some(id) = retired_id(&dir) else { continue };
            let Ok(_claim) = jobs.claim(&id) else {
                continue;
            };
            if repo.get_by_origin(&id, OriginFilter::All)?.is_some() {
                continue;
            }
            if let Err(err) = fs::remove_dir_all(&dir) {
                tracing::warn!(%err, "Could not remove a retained recording");
                skipped += 1;
            }
        }
    }
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_reclaims_python_orphans_and_only_stale_tombstones() {
        let db = ow_db::Database::in_memory().unwrap();
        let repo = MeetingsRepository::new(db.clone());
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let folders = MeetingFolders::load(&db, root, root).unwrap();
        let jobs = RefinalizeCoordinator::new();
        for name in [
            "m_abcdfed001",
            "m_abcdfed002",
            "m_abcdfed003",
            "devices",
            "m_family",
            ".deleting-m_old-abc",
            ".deleting-m_new-abc",
        ] {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("audio.wav"), b"audio").unwrap();
        }
        fs::write(root.join("m_abcdfed002/mic_session.pcm"), b"pending").unwrap();
        let _claim = jobs.claim("m_abcdfed003").unwrap();
        let old = root.join(".deleting-m_old-abc");
        fs::set_times(
            &old,
            fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1000)),
        )
        .unwrap();
        super::super::clear_past_meetings(&folders, &repo, &jobs, false).unwrap();
        assert!(old.exists() && root.join("m_abcdfed001").exists());
        super::super::clear_past_meetings(&folders, &repo, &jobs, true).unwrap();
        assert!(!old.exists() && !root.join("m_abcdfed001").exists());
        for name in [
            "m_abcdfed002",
            "m_abcdfed003",
            "devices",
            "m_family",
            ".deleting-m_new-abc",
        ] {
            assert!(root.join(name).join("audio.wav").is_file(), "{name}");
        }
    }
}
