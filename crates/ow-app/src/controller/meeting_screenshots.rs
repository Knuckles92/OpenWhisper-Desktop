//! Desktop-only access. Never attach screenshot metadata to meeting events.
use super::{AppController, ControllerError, ControllerResult, HostedKind};
use ow_meeting::screenshots::{Gallery, MeetingScreenshot, ScreenshotTarget};
use ow_remote::host_folders::HostFolders;

impl AppController {
    pub fn begin_meeting_screenshot(&self, meeting_id: &str) -> ControllerResult<ScreenshotTarget> {
        Ok(self.meetings.engine.begin_meeting_screenshot(meeting_id)?)
    }

    pub fn meeting_screenshot_is_current(&self, target: &ScreenshotTarget) -> bool {
        self.meetings.engine.meeting_screenshot_is_current(target)
    }

    pub fn keep_meeting_screenshot(
        &self,
        target: &ScreenshotTarget,
        png: &[u8],
    ) -> ControllerResult<MeetingScreenshot> {
        Ok(self.meetings.engine.keep_meeting_screenshot(target, png)?)
    }

    fn meeting_gallery(&self, meeting_id: &str) -> ControllerResult<Gallery> {
        let meeting = self
            .meetings
            .repo
            .get_by_origin(meeting_id, ow_db::OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound("Meeting unavailable.".into()))?;
        let files =
            match ow_db::host_index::source(&self.database, HostedKind::Meeting, meeting_id)? {
                Some(key) => {
                    HostFolders::from_settings(&self.paths, &self.core_settings_snapshot())
                        .meeting_screenshots(&key)
                }
                None => ow_db::meeting_screenshots::files(&meeting),
            };
        Ok(Gallery::new(files))
    }

    pub fn list_meeting_screenshots(
        &self,
        meeting_id: &str,
    ) -> ControllerResult<Vec<MeetingScreenshot>> {
        Ok(self.meeting_gallery(meeting_id)?.list())
    }

    pub fn read_meeting_screenshot(&self, meeting_id: &str, id: &str) -> ControllerResult<Vec<u8>> {
        Ok(self.meeting_gallery(meeting_id)?.read(id)?)
    }
}
