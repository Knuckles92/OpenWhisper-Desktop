//! Walkthrough screenshots, markup, retention and saved versions.

use super::*;

use crate::adapters::{decode_base64, encode_base64};
use chrono::Utc;
use ow_ai::error::CancelToken as AiCancelToken;
use ow_core::host_jobs::REMOTE_HOST;
use ow_db::backup::GateActivity;
use ow_platform::capture::CaptureRect;
use ow_remote::ai_client::RemoteWriteUp;
use ow_walkthrough::library as wt_library;
use ow_walkthrough::snap::RgbaImage;
use ow_walkthrough::storage as wt_storage;
use ow_walkthrough::write_up::{parse_document_text, publish_write_up};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// A screenshot's file, when it was written and its size.
pub type ShotStamp = (PathBuf, std::time::SystemTime, u64);

fn writeup_error(error: ow_remote::RemoteError) -> ControllerError {
    match error {
        ow_remote::RemoteError::Request {
            code: Some(code), ..
        } if code == "canceled" => ControllerError::Busy("canceled".into()),
        error => ControllerError::Busy(error.to_string()),
    }
}

impl AppController {
    pub fn edit_walkthrough_prompt(
        &self,
        edit: wt_library::PromptEdit,
    ) -> ControllerResult<wt_library::PromptState> {
        self.commit_core_settings(|current| {
            let mut next = current.clone();
            wt_library::PromptState::apply(&mut next.walkthroughs, edit)?;
            Ok(next)
        })?;
        Ok(wt_library::PromptState::read(
            &self.core_settings_snapshot().walkthroughs,
        ))
    }

    pub fn walkthrough_retention(&self) -> wt_library::RetentionPolicy {
        wt_library::RetentionPolicy::read(&self.save_folders().captures)
    }

    /// Share the same exclusion as document publication and capture storage
    /// moves. Never rebuild the in-memory list over a live session.
    pub fn prune_walkthroughs(
        &self,
        change: Option<(&wt_library::RetentionPolicy, u32)>,
    ) -> ControllerResult<wt_library::PruneReport> {
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let _publish = self.walkthroughs.publish.try_lock().map_err(|_| {
            ControllerError::Busy(
                "A walkthrough is being saved. Try again when it finishes.".into(),
            )
        })?;
        let root = self.save_folders().captures;
        let report = match change {
            Some((expected, days)) => expected.change(&root, days)?,
            None => wt_library::prune_report(&root, None),
        };
        if !report.removed.is_empty() {
            let deleted: std::collections::HashSet<_> = report.removed.iter().collect();
            self.walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|item| !deleted.contains(&item.detail.id));
            for id in &report.removed {
                self.remove_walkthrough_annotation(id);
            }
            self.emit_ui_event("walkthrough:removed", json!({"ids":report.removed}));
        }
        Ok(report)
    }

    pub(crate) fn walkthrough_folder(&self, id: &str) -> PathBuf {
        self.save_folders().captures.join(id)
    }

    /// Read one preview on demand. The compact manifest has no image bytes,
    /// and listing recent sessions should not serialize an entire storyboard.
    pub fn walkthrough_preview(
        &self,
        id: &str,
        shot_id: Option<&str>,
    ) -> Option<UiWalkthroughShot> {
        self.walkthrough_preview_for_display(id, shot_id, false)
    }

    pub fn walkthrough_preview_for_display(
        &self,
        id: &str,
        shot_id: Option<&str>,
        thumbnail: bool,
    ) -> Option<UiWalkthroughShot> {
        if Path::new(id).file_name()?.to_str()? != id {
            return None;
        }
        let mut shot = {
            let list = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = list.iter().find(|w| w.detail.id == id)?;
            let shots = &entry.detail.shots;
            let mut shot = match shot_id {
                Some(key) => shots.iter().find(|s| s.id == key),
                None => shots.iter().find(|s| s.included).or_else(|| shots.first()),
            }?
            .clone();
            if thumbnail
                && let Some((key, url)) = &entry.latest_thumbnail
                && key == &shot.id
            {
                shot.image_data_url = Some(url.clone());
            }
            shot
        };
        if shot.image_data_url.is_none()
            && let Some(name) = shot
                .image_path
                .as_deref()
                .and_then(|path| Path::new(path).file_name()?.to_str())
            && name.starts_with("shot-")
            && name.ends_with(".png")
            && let Ok(file) =
                ow_walkthrough::storage::local_file(&self.walkthrough_folder(id), name)
            && let Ok(bytes) = fs::read(file)
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            let preview = if thumbnail {
                RgbaImage::from_png_bytes(&bytes)
                    .ok()?
                    .walkthrough_thumbnail()
                    .ok()?
            } else {
                None
            };
            shot.image_data_url = Some(format!(
                "data:image/png;base64,{}",
                encode_base64(preview.as_deref().unwrap_or(&bytes))
            ));
        }
        Some(shot)
    }

    /// Which version of a screenshot's file is on disk. It changes when markup is saved.
    pub fn walkthrough_shot_stamp(&self, id: &str, shot_id: &str) -> Option<ShotStamp> {
        let path = {
            let list = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = list.iter().find(|w| w.detail.id == id)?;
            let shot = entry.detail.shots.iter().find(|s| s.id == shot_id)?;
            PathBuf::from(shot.image_path.as_ref()?)
        };
        let file = self.walkthrough_folder(id).join(path.file_name()?);
        let meta = fs::metadata(&file).ok()?;
        Some((file, meta.modified().ok()?, meta.len()))
    }

    pub(crate) fn persist_walkthrough_detail(&self, detail: &UiWalkthroughDetail) {
        if let Err(err) = detail.save_metadata(&self.walkthrough_folder(&detail.id)) {
            warn!("Could not save walkthrough metadata: {err}");
        }
    }

    pub(crate) fn load_persisted_walkthroughs(root: &Path) -> Vec<StoredWalkthrough> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(root) else {
            return out;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir()
                && let Ok(detail) = UiWalkthroughDetail::load(&dir)
            {
                out.push(StoredWalkthrough {
                    narration: None,
                    latest_thumbnail: None,
                    observer: None,
                    writeup_style: None,
                    detail,
                    session: None,
                    recorder: None,
                    recording_guard: None,
                });
            }
        }
        out.sort_by(|a, b| b.detail.created_at.cmp(&a.detail.created_at));
        out
    }

    pub fn take_screenshot(&self) -> ControllerResult<()> {
        self.request_snap(ow_walkthrough::snap_session::Source::Shortcut, None, None)
    }

    /// Resolve the destination once. A late request must never enter a different guide.
    pub fn request_snap(
        &self,
        source: ow_walkthrough::snap_session::Source,
        expected: Option<&str>,
        choice: Option<ow_core::WalkthroughSnapMode>,
    ) -> ControllerResult<()> {
        let recording = self
            .list_walkthroughs()
            .into_iter()
            .find(|w| matches!(w.status.as_str(), "capturing" | "paused"));
        if recording.as_ref().is_some_and(|w| w.status == "paused")
            || expected.is_some_and(|id| recording.as_ref().is_none_or(|w| w.id != id))
        {
            return Err(ControllerError::Busy(
                "Start or resume the walkthrough to take a screenshot.".into(),
            ));
        }
        if let Some(mode) = choice {
            if recording.is_none() {
                return Err(ControllerError::Busy("No active walkthrough.".into()));
            }
            self.commit_core_settings(|current| {
                let mut next = current.clone();
                next.walkthroughs.walkthrough_snap_mode = mode;
                Ok(next)
            })?;
        }
        let req = ow_walkthrough::snap_session::Request::new(
            recording.map(|w| w.id),
            source,
            self.core_settings_snapshot()
                .walkthroughs
                .walkthrough_snap_mode,
            choice,
        );
        self.emit_ui_event("snap:requested", json!(req));
        Ok(())
    }

    /// Only a confirmed, already-frozen selection enters the storyboard.
    pub fn keep_snap(&self, id: &str, data_url: &str) -> ControllerResult<UiWalkthroughDetail> {
        let bytes = decode_base64(data_url).map_err(ControllerError::InvalidInput)?;
        let image = RgbaImage::from_png_bytes(&bytes)?;
        self.capture_shot(id, || Ok(image), true)
    }

    pub fn standalone_snapshot(
        &self,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<String> {
        Ok(format!(
            "data:image/png;base64,{}",
            encode_base64(&self.capture_frame(region)?.to_png_bytes()?)
        ))
    }

    pub fn capture_frame(&self, region: Option<CaptureRegionInput>) -> ControllerResult<RgbaImage> {
        let rect = match region {
            Some(r) if r.width > 0 && r.height > 0 => CaptureRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            _ => {
                let monitors = self.screen_capture.list_monitors().unwrap_or_default();
                monitors
                    .into_iter()
                    .find(|m| m.is_primary)
                    .map(|m| m.bounds)
                    .unwrap_or(CaptureRect {
                        x: 0,
                        y: 0,
                        width: 1280,
                        height: 720,
                    })
            }
        };

        let frame = self
            .screen_capture
            .grab_region(rect)
            .map_err(ControllerError::Platform)?;
        Ok(RgbaImage::from_rgba(frame.width, frame.height, frame.rgba)?)
    }

    /// Capture a real desktop screenshot via `ow_platform::capture::ScreenCapturePort`, save PNG to
    /// the walkthrough folder, attach it to the storyboard, and return the updated detail.
    pub fn capture_walkthrough_shot(
        &self,
        id: &str,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(id, || self.capture_frame(region), false)
    }

    pub fn capture_drawing(
        &self,
        id: &str,
        shot: ow_walkthrough::live::Shot,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(
            id,
            || {
                let monitors = self
                    .screen_capture
                    .list_monitors()
                    .map_err(ControllerError::Platform)?;
                if !monitors.iter().any(|m| {
                    m.name == shot.display_name
                        && ow_walkthrough::snap::Rect::new(
                            m.bounds.x,
                            m.bounds.y,
                            m.bounds.width as i32,
                            m.bounds.height as i32,
                        ) == shot.display
                }) {
                    return Err(ControllerError::Busy(
                        "The display layout changed. Select the capture area again.".into(),
                    ));
                }
                let mut image = self.capture_frame(Some(CaptureRegionInput {
                    x: shot.bounds.x,
                    y: shot.bounds.y,
                    width: shot.bounds.width as u32,
                    height: shot.bounds.height as u32,
                }))?;
                shot.paint(&mut image);
                Ok(image)
            },
            true,
        )
    }

    /// Live controls never need the full-resolution PNG over IPC.
    pub fn capture_live_shot(
        &self,
        id: &str,
        region: Option<CaptureRegionInput>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        self.capture_shot(id, || self.capture_frame(region), true)
    }

    fn capture_shot(
        &self,
        id: &str,
        frame: impl FnOnce() -> ControllerResult<RgbaImage>,
        thumbnail: bool,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = list
            .iter_mut()
            .find(|w| w.detail.id == id)
            .ok_or_else(|| ControllerError::NotFound(format!("Walkthrough `{id}` not found")))?;
        if entry.recorder.is_none() || entry.detail.status != "capturing" {
            return Err(ControllerError::Busy(
                "Start or resume the walkthrough before capturing a screenshot.".into(),
            ));
        }
        let prev_ts = entry
            .detail
            .shots
            .iter()
            .map(|s| s.timestamp_sec)
            .fold(0.0, f64::max);
        let timestamp_sec = entry
            .recorder
            .as_ref()
            .map_or(prev_ts, |r| r.elapsed_seconds().max(prev_ts));
        let frame = frame()?;
        let png_bytes = frame.to_png_bytes()?;

        let window_title = self
            .focus_context
            .capture_focus()
            .ok()
            .flatten()
            // The canvas has the keyboard while a mark is drawn. It isn't what the shot shows.
            .filter(|f| !f.window_title.starts_with("RustyWhisper Live Ink"))
            .map(|f| {
                if !f.window_title.trim().is_empty() {
                    f.window_title
                } else if !f.app_name.trim().is_empty() {
                    f.app_name
                } else {
                    "Desktop Capture".to_owned()
                }
            })
            .unwrap_or_else(|| "Desktop Capture".to_owned());

        let step_number = (entry.detail.shots.len() + 1) as u32;
        let shot_id = format!("shot-{}", Uuid::new_v4());
        let small = if thumbnail {
            frame.walkthrough_thumbnail()?
        } else {
            None
        };
        let data_url = format!(
            "data:image/png;base64,{}",
            encode_base64(small.as_deref().unwrap_or(&png_bytes))
        );
        let shot_path = entry
            .session
            .as_mut()
            .ok_or_else(|| ControllerError::Busy("No capture session".into()))?
            .add_png(&png_bytes, timestamp_sec)?
            .ok_or_else(|| {
                ControllerError::Busy("This walkthrough is no longer recording.".into())
            })?
            .path;
        entry.detail.duration_sec = entry.detail.duration_sec.max(timestamp_sec.ceil() as u64);
        let shot = UiWalkthroughShot {
            id: shot_id,
            step_number,
            timestamp_sec,
            title: format!("Step {step_number}"),
            narration: String::new(),
            agent_notes: Vec::new(),
            window_title,
            annotation_summary: "Original capture".to_owned(),
            aspect_color: "linear-gradient(135deg, rgba(10,132,255,0.18), rgba(48,209,88,0.14))"
                .to_owned(),
            included: true,
            image_data_url: None,
            image_path: Some(shot_path.display().to_string()),
        };
        // The panel and main window request the same new thumbnail. Share
        // only the latest one, keeping native memory bounded for long guides.
        entry.latest_thumbnail = thumbnail.then(|| (shot.id.clone(), data_url.clone()));
        entry.detail.shots.push(shot);
        entry.detail.shot_count = entry.detail.shots.iter().filter(|s| s.included).count();
        // Keep the full PNG on disk. Only the new frame travels back on the
        // capture command, so a long recording does not resend every prior PNG.
        let mut detail = entry.detail.clone();
        // Do not expose the new count until the atomic checkpoint is closed.
        // Immediate Cancel must never race the checkpoint's temporary file.
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(last) = detail.shots.last_mut() {
            last.image_data_url = Some(data_url);
        }
        self.publish_event(
            ow_core::AppEvent::WalkthroughShotAdded {
                job_id: ow_core::JobId::from(detail.id.clone()),
                shot_count: u32::try_from(detail.shot_count).unwrap_or(u32::MAX),
            },
            None,
        );
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(detail)
    }

    pub fn edit_walkthrough_board(
        &self,
        id: &str,
        edit: ow_walkthrough::desktop::LiveBoardEdit,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = list
            .iter_mut()
            .find(|w| w.detail.id == id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let session = entry
            .session
            .as_mut()
            .filter(|_| entry.recorder.is_some())
            .ok_or_else(|| {
                ControllerError::Busy("This walkthrough is no longer recording.".into())
            })?;
        entry.detail.edit_live_board(session, edit)?;
        entry
            .latest_thumbnail
            .take_if(|(id, _)| !entry.detail.shots.iter().any(|s| &s.id == id));
        let detail = entry.detail.clone();
        self.persist_walkthrough_detail(&detail);
        drop(list);
        self.emit_ui_event(
            "walkthrough:updated",
            json!({
                "walkthroughId":id, "shotCount":detail.shot_count, "status":detail.status
            }),
        );
        Ok(detail)
    }

    /// Persist annotated PNG markup for a walkthrough shot onto disk so exports embed it.
    pub fn save_walkthrough_shot_markup(
        &self,
        id: &str,
        shot_id: &str,
        image_data_url: String,
        annotation_summary: String,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let png_bytes = decode_base64(&image_data_url)
            .map_err(|e| ControllerError::InvalidInput(format!("invalid PNG data URL: {e}")))?;
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = self.walkthrough_folder(id);
        let prefs = self.core_settings_snapshot().walkthroughs;
        let library = || {
            self.walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let missing = || ControllerError::NotFound(format!("Walkthrough `{id}` not found"));
        let list = library();
        let entry = list
            .iter()
            .find(|w| w.detail.id == id)
            .ok_or_else(missing)?;
        if !entry.detail.shots.iter().any(|s| s.id == shot_id) {
            return Err(ControllerError::NotFound(format!(
                "Shot `{shot_id}` not found"
            )));
        }
        // Release the library lock during potentially long PDF/Word generation.
        // Live boards retain it to prevent a concurrent shot addition or undo.
        let prior = entry.detail.clone();
        let guard = (prior.status != "ready").then_some(list);
        let mut detail =
            prior.save_markup(&folder, &prefs, shot_id, &png_bytes, annotation_summary)?;
        let mut list = guard.unwrap_or_else(library);
        let entry = list
            .iter_mut()
            .find(|w| w.detail.id == id)
            .ok_or_else(missing)?;
        entry.latest_thumbnail = None;
        entry.detail.clone_from(&detail);
        drop(list);
        if let Some(shot) = detail.shots.iter_mut().find(|s| s.id == shot_id) {
            shot.image_data_url = Some(image_data_url);
        }
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(detail)
    }

    pub fn hold_walkthrough_note(&self, id: &str, held: bool) -> ControllerResult<()> {
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Err(ControllerError::NotFound("Walkthrough not found".into()));
        };
        let Some((session, recorder)) = entry.session.as_mut().zip(entry.recorder.as_ref()) else {
            return Err(ControllerError::Busy(
                "This walkthrough is no longer recording.".into(),
            ));
        };
        let at = recorder.elapsed_seconds();
        if !held {
            session.release_note(at);
        } else if entry.detail.notes_enabled && entry.detail.status == "capturing" {
            session.hold_note(at);
        } else {
            return Err(ControllerError::Busy(
                "Start a walkthrough with Write-up on to record a note.".into(),
            ));
        }
        drop(list);
        self.emit_note_state(id, held, at);
        Ok(())
    }

    fn emit_note_state(&self, id: &str, held: bool, at: f64) {
        self.emit_ui_event(
            "walkthrough:note",
            json!({"walkthroughId": id, "held": held, "atSec": at}),
        );
    }

    pub fn pause_walkthrough(
        &self,
        id: &str,
        paused: bool,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.recorder.is_none() {
            return Err(ControllerError::Busy(
                "This walkthrough is no longer recording.".into(),
            ));
        }
        let mut release_at = None;
        if let Some(ref mut sess) = entry.session {
            if paused {
                if let Some(r) = entry.recorder.as_mut() {
                    let at = r.elapsed_seconds();
                    sess.release_note(at);
                    release_at = Some(at);
                    r.pause();
                }
                sess.pause()?;
                entry.detail.status = "paused".into();
            } else {
                sess.resume()?;
                if let Some(r) = entry.recorder.as_mut() {
                    r.resume();
                }
                entry.detail.status = "capturing".into();
            }
        }
        if let Some(observer) = &entry.observer {
            observer.timer.set_paused(paused);
        }
        entry.detail.status = if paused {
            "paused".to_owned()
        } else {
            "capturing".to_owned()
        };
        if let Some(recorder) = &entry.recorder {
            entry.detail.duration_sec = recorder.elapsed_seconds() as u64;
        }
        let detail = entry.detail.clone();
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(at) = release_at {
            self.emit_note_state(id, false, at);
        }
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(Some(detail))
    }

    pub fn cancel_walkthrough(&self, id: &str) -> ControllerResult<bool> {
        // A decoder holds the publication lock. Let MCP and panel cancellation
        // reach the operation without waiting for every section to finish.
        if let Some(job) = self
            .walkthrough_writing()
            .filter(|job| job.id == id && job.section.is_some())
        {
            return Ok(self.cancel_walkthrough_writeup(id, &job.operation));
        }
        self.discard_walkthrough(id, true)
    }

    fn discard_walkthrough(&self, id: &str, recording_only: bool) -> ControllerResult<bool> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pos) = list.iter().position(|w| w.detail.id == id) else {
            return Ok(false);
        };
        let removed = &mut list[pos];
        if recording_only && removed.recorder.is_none() {
            return Ok(false);
        }
        let folder = self.walkthrough_folder(id);
        if removed.recorder.is_some()
            && removed
                .session
                .as_ref()
                .is_some_and(|s| s.is_continuation())
        {
            removed.observer = None;
            if let Some(mut recorder) = removed.recorder.take() {
                recorder.cancel()?;
            }
            removed.recording_guard = None;
            let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                &folder.join(wt_storage::AUDIO_NAME),
            ));
            if let Some(mut session) = removed.session.take() {
                session.discard()?;
            }
            let mut restored = UiWalkthroughDetail::load(&folder)?;
            restored.reference.clone_from(&removed.detail.reference);
            removed.detail = restored.clone();
            removed.writeup_style = None;
            self.persist_walkthrough_detail(&restored);
            drop(list);
            self.event_emitter.emit(
                "walkthrough:updated",
                json!({
                    "walkthroughId": id, "shotCount": restored.shot_count, "status": restored.status,
                    "discarded": recording_only,
                }),
            );
            return Ok(true);
        }
        removed.observer = None;
        if let Some(mut recorder) = removed.recorder.take() {
            recorder.cancel()?;
        }
        if let Some(ref mut sess) = removed.session {
            sess.end();
        }
        if removed.detail.status != "ready" {
            removed.detail.status = "interrupted".into();
        }
        removed.recording_guard = None;
        if folder.exists() {
            // Acknowledged or canceled journals leave their empty parent behind.
            // remove_dir refuses nonempty directories, including recoverable audio.
            let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                &folder.join(wt_storage::AUDIO_NAME),
            ));
            if wt_library::legacy_id(id) {
                let _ = fs::remove_dir(ow_audio::journal::recovery_directory(
                    &folder.join("narration.wav"),
                ));
            }
            wt_library::delete_entry(&folder)?;
        }
        list.remove(pos);
        drop(list);
        self.remove_walkthrough_annotation(id);
        // Rune closes a new recording on removal, before the ready update below.
        // A resumed recording instead ends with the restored draft update above.
        self.emit_ui_event(
            "walkthrough:removed",
            json!({"ids":[id], "discarded": recording_only}),
        );
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": id,
                "shotCount": 0,
                "status": "ready",
            }),
        );
        Ok(true)
    }

    pub(crate) fn remove_walkthrough_annotation(&self, id: &str) {
        if let Err(err) = self.history_repo.delete_annotation("walkthrough", id) {
            warn!("Could not remove notes for a deleted walkthrough: {err}");
        }
    }

    pub fn delete_walkthrough(&self, id: &str) -> ControllerResult<bool> {
        self.discard_walkthrough(id, false)
    }

    /// Generate a new versioned write-up (`Version N of M`) via `ow_walkthrough::write_up` + `ow-ai`.
    pub(crate) fn write_walkthrough_version(
        &self,
        id: &str,
        style: String,
        custom_prompt: Option<String>,
        cancel: AiCancelToken,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        if cancel.is_cancelled() {
            return Err(ControllerError::Busy("canceled".into()));
        }
        let snapshot = {
            let list = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list.iter()
                .find(|w| w.detail.id == id)
                .map(|w| w.detail.clone())
        };
        let Some(wt) = snapshot else {
            return Ok(None);
        };
        wt.require_editable()?;

        let folder = self.walkthrough_folder(id);
        let prefs = self.core_settings_snapshot().walkthroughs;
        let styles = wt_library::load_styles(&prefs);
        let instructions = custom_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if style == "Default" || style == "Your own" || style == "Walkthrough" {
                    Some(prefs.walkthrough_write_up_instructions.as_str()).filter(|s| !s.is_empty())
                } else {
                    None
                }
            })
            .or_else(|| wt_library::style_named(&style, &styles).map(|s| s.instructions.as_str()))
            .unwrap_or(&style)
            .to_owned();
        let (spoken, doc) = {
            let _publish = self
                .walkthroughs
                .publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let spoken = wt.result(&folder, Some(1), &prefs)?;
            (spoken, wt_storage::load_document(&folder)?)
        };
        let shots: Vec<_> = doc.sections.iter().filter_map(|s| s.shot.clone()).collect();
        let names: Vec<_> = shots
            .iter()
            .map(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let notes = wt_library::held_notes(&doc)
            .into_iter()
            .map(|n| (n.text, n.section))
            .collect();
        let markdown = fs::read_to_string(&spoken.markdown)?;
        let follow_notes = prefs.walkthrough_write_up_notes;
        let duration_s = doc.duration_s;
        let (generated_md, look) = if prefs.walkthrough_write_up_agent == REMOTE_HOST {
            let job = RemoteWriteUp {
                markdown,
                instructions,
                follow_notes,
                duration_s,
                shots,
                notes,
            };
            let host = Arc::clone(&self.remote_ai);
            let done =
                run_future_sync(
                    async move { host.write_up_cancellable(job, cancel.cancelled()).await },
                )
                .ok_or_else(|| ControllerError::Busy("RustyWhisper is shutting down.".to_owned()))?
                .map_err(writeup_error)?;
            (
                parse_document_text(done["markdown"].as_str().unwrap_or_default(), &names).0,
                serde_json::from_value(done["look"].clone()).unwrap_or_default(),
            )
        } else {
            let job = ow_remote::ai_host::WriteUpJob {
                folder: folder.clone(),
                markdown,
                instructions,
                follow_notes,
                duration_s,
                shots: names,
                notes,
            };
            let runner = self.agent_runner();
            let agent = prefs.walkthrough_write_up_agent;
            let done = run_future_sync(async move {
                crate::host_ai::write_document(runner, &agent, job, cancel).await
            })
            .ok_or_else(|| ControllerError::Busy("RustyWhisper is shutting down.".into()))?
            .map_err(writeup_error)?;
            (
                done.markdown,
                wt_storage::Look {
                    text_color: done.text_color,
                    heading_color: done.heading_color,
                    font: done.font,
                },
            )
        };
        if generated_md.trim().is_empty() {
            return Err(ControllerError::Busy(
                "The agent returned an empty document".into(),
            ));
        }
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.get_walkthrough_detail(id).as_ref() != Some(&wt) {
            return Err(ControllerError::Busy(
                "The guide changed during the write-up. Try again.".into(),
            ));
        }
        self.finish_writeup_operation()?;
        publish_write_up(
            &spoken,
            &generated_md,
            &look,
            prefs.walkthrough_page_size,
            None,
            true,
        )?;
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.detail.writeup_versions.is_empty() {
            entry
                .detail
                .writeup_versions
                .push(UiWalkthroughWriteupVersion {
                    version: 1,
                    style: "As-spoken".to_owned(),
                    created_at: entry.detail.created_at.clone(),
                    markdown: entry.detail.writeup_markdown.clone(),
                });
        }
        let next_ver = (entry.detail.writeup_versions.len() + 1) as u32;
        entry
            .detail
            .writeup_versions
            .push(UiWalkthroughWriteupVersion {
                version: next_ver,
                style,
                created_at: Utc::now().to_rfc3339(),
                markdown: generated_md.clone(),
            });
        entry.detail.active_writeup_version = Some(next_ver);
        entry.detail.writeup_markdown = generated_md;
        let detail = entry.detail.clone();
        drop(list);

        self.persist_walkthrough_detail(&detail);
        self.event_emitter.emit(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id,
                "shotCount": detail.shot_count,
                "status": detail.status,
            }),
        );
        Ok(Some(detail))
    }

    /// Export walkthrough to PDF, DOCX, or Markdown embedding real captured/annotated PNG shots.
    pub fn export_walkthrough_aligned(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
        version: Option<u32>,
    ) -> ControllerResult<WalkthroughExportOutcome> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound(format!("Walkthrough `{id}` not found")))?;
        let result = detail.result(
            &self.walkthrough_folder(id),
            version,
            &self.core_settings_snapshot().walkthroughs,
        )?;
        Ok(detail.export(&result, format, output_path.as_deref())?)
    }
}
