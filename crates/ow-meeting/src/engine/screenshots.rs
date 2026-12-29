//! Desktop-only pictures stored beside the recording. The dashboard, notes
//! and text exports never receive a screenshot list or file path.
use super::{LifecycleState, MeetingEngine, MeetingError, MeetingResult, Ordering, Uuid};
use crate::playback::plain;
pub use ow_core::meeting_screenshots::MeetingScreenshot;
use ow_core::meeting_screenshots::{HEADER_BYTES, MAX_BYTES, MAX_SECONDS, valid_header};
use ow_db::meeting_screenshots::local_spool;
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// Kept by the desktop until the annotation editor closes. A pause invalidates
/// even an editor that stays open until after the same meeting resumes.
#[derive(Clone, Debug)]
pub struct ScreenshotTarget {
    pub meeting_id: String,
    pub seconds: u64,
    epoch: Uuid,
}

fn unavailable() -> MeetingError {
    MeetingError::InvalidState("This meeting is no longer recording.".into())
}

fn invalid_image() -> MeetingError {
    MeetingError::Validation("The screenshot is invalid or too large.".into())
}

fn validate(bytes: &[u8]) -> MeetingResult<()> {
    let header: &[u8; HEADER_BYTES] = bytes
        .get(..HEADER_BYTES)
        .and_then(|h| h.try_into().ok())
        .ok_or_else(invalid_image)?;
    if !valid_header(header, bytes.len() as u64) {
        return Err(invalid_image());
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(|_| invalid_image())?;
    if reader.info().animation_control.is_some() {
        return Err(invalid_image());
    }
    // Decode one row at a time, including CRC and final chunk checks.
    while reader.next_row().map_err(|_| invalid_image())?.is_some() {}
    reader.finish().map_err(|_| invalid_image())
}

impl MeetingEngine {
    /// Serialize only the initial check and final atomic publish with pause/end.
    /// Encoding and all large writes happen outside the lifecycle lock.
    fn live_screenshot<T>(
        &self,
        meeting_id: &str,
        expected: Option<Uuid>,
        apply: impl FnOnce(&Path, Uuid, u64) -> MeetingResult<T>,
    ) -> MeetingResult<T> {
        let lifecycle = self
            .lifecycle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if lifecycle.state() != LifecycleState::Active {
            return Err(unavailable());
        }
        let guard = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = guard
            .as_ref()
            .filter(|s| {
                s.meeting_id == meeting_id
                    && expected.is_none_or(|epoch| epoch == s.screenshot_epoch)
                    && s.accepting_frames.load(Ordering::Acquire)
            })
            .ok_or_else(unavailable)?;
        let seconds = live.notes.capture().clock.elapsed_s().floor() as u64;
        let row = self.deps.repo.get(meeting_id)?.ok_or_else(unavailable)?;
        if row.status != "active"
            || row.ended_at.is_some()
            || local_spool(&row) != Some(live.spool.dir())
            || seconds > MAX_SECONDS
        {
            return Err(unavailable());
        }
        apply(live.spool.dir(), live.screenshot_epoch, seconds)
    }

    pub fn begin_meeting_screenshot(&self, meeting_id: &str) -> MeetingResult<ScreenshotTarget> {
        self.live_screenshot(meeting_id, None, |_, epoch, seconds| {
            Ok(ScreenshotTarget {
                meeting_id: meeting_id.into(),
                seconds,
                epoch,
            })
        })
    }

    pub fn meeting_screenshot_is_current(&self, target: &ScreenshotTarget) -> bool {
        self.live_screenshot(&target.meeting_id, Some(target.epoch), |_, _, _| Ok(()))
            .is_ok()
    }

    pub fn keep_meeting_screenshot(
        &self,
        target: &ScreenshotTarget,
        png: &[u8],
    ) -> MeetingResult<MeetingScreenshot> {
        let directory =
            self.live_screenshot(&target.meeting_id, Some(target.epoch), |dir, _, now| {
                if target.seconds > now {
                    return Err(unavailable());
                }
                Ok(dir.to_path_buf())
            })?;
        validate(png)?;
        let mut temp = NamedTempFile::new_in(&directory)?;
        temp.write_all(png)?;
        temp.as_file().sync_all()?;
        self.live_screenshot(&target.meeting_id, Some(target.epoch), |dir, _, _| {
            if dir != directory {
                return Err(unavailable());
            }
            let id = Uuid::new_v4().simple().to_string();
            let seconds = target.seconds;
            let name = format!("snap-{seconds:09}-{id}.png");
            temp.persist_noclobber(dir.join(name))
                .map_err(|err| err.error)?;
            Ok(MeetingScreenshot { id, seconds })
        })
    }
}

/// Paths come exclusively from a local spool or an indexed paired recording.
/// Selection compares opaque IDs and never joins any user-supplied path.
pub struct Gallery(Vec<(MeetingScreenshot, PathBuf)>);

impl Gallery {
    pub fn new(files: Vec<PathBuf>) -> Self {
        let mut shots: Vec<_> = files
            .into_iter()
            .filter_map(|path| {
                let shot = MeetingScreenshot::parse(path.file_name()?.to_str()?)?;
                Some((shot, path))
            })
            .collect();
        shots.sort_by(|(a, _), (b, _)| (a.seconds, &a.id).cmp(&(b.seconds, &b.id)));
        Self(shots)
    }

    pub fn list(self) -> Vec<MeetingScreenshot> {
        self.0.into_iter().map(|(shot, _)| shot).collect()
    }

    pub fn read(self, id: &str) -> MeetingResult<Vec<u8>> {
        let (_, path) = self
            .0
            .into_iter()
            .find(|(shot, _)| shot.id == id)
            .ok_or_else(|| MeetingError::NotFound("Screenshot unavailable.".into()))?;
        if !path.parent().is_some_and(|p| plain(p, true)) || !plain(&path, false) {
            return Err(invalid_image());
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        validate(&bytes)?;
        Ok(bytes)
    }
}
