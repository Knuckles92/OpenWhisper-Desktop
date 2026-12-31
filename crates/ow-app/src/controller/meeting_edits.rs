//! Changing, exporting and recovering saved meetings.

use super::*;

use ow_db::{Meeting as StoredMeeting, UpsertSpeaker};
use ow_meeting::export::{
    ExportFormat as MeetingExportFmt, export_bulk_zip, export_meeting, sanitize_filename,
};
use ow_meeting::recovery::{
    delete_local_meeting, recover_with_optional_speech, scan_profile_meetings,
};
use ow_meeting::state::{MeetingState, MeetingStateStore, StoredSegment};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

impl AppController {
    pub fn pause_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meetings.engine.active_meeting_id().as_deref() == Some(id) {
            self.meetings.engine.pause()?;
            self.publish_event(
                ow_core::AppEvent::MeetingPaused {
                    meeting_id: id.to_owned(),
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "paused" }),
            );
        }
        self.get_meeting_detail(id)
    }

    pub fn resume_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meetings.engine.active_meeting_id().as_deref() == Some(id) {
            self.meetings.engine.resume()?;
            self.publish_event(
                ow_core::AppEvent::MeetingResumed {
                    meeting_id: id.to_owned(),
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "live" }),
            );
        }
        self.get_meeting_detail(id)
    }

    /// Toggle AI insights mid-meeting with fresh per-meeting consent (`a24-insights-on-after-approval`).
    pub async fn set_meeting_insights_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> ControllerResult<SetMeetingInsightsResult> {
        if self.meetings.engine.active_meeting_id().as_deref() != Some(id) {
            return Err(ControllerError::InvalidInput(
                "AI insights can only be toggled on the active live meeting.".to_owned(),
            ));
        }
        if !enabled {
            self.meetings.engine.set_cloud_enabled(false)?;
            self.publish_meeting_insights(id, false);
            return Ok(SetMeetingInsightsResult {
                enabled: false,
                message: "AI insights turned off for this meeting.".to_owned(),
            });
        }

        let settings = self.core_settings_snapshot();
        if settings.meetings.builtin_note_taker().is_none() {
            return Err(ControllerError::InvalidInput(
                "Choose a built-in note taker in Meeting Intelligence settings.".into(),
            ));
        }
        let dest = crate::meeting_runtime::notes_destination(&settings);
        match self
            .meetings
            .engine
            .enable_live_intelligence(dest, false)
            .await
        {
            Ok(_) => {
                self.publish_meeting_insights(id, true);
                Ok(SetMeetingInsightsResult {
                    enabled: true,
                    message: "AI insights enabled for this meeting.".to_owned(),
                })
            }
            Err(err) => Ok(SetMeetingInsightsResult {
                enabled: false,
                message: err.to_string(),
            }),
        }
    }

    pub(crate) fn publish_meeting_insights(&self, id: &str, enabled: bool) {
        if self.meetings.engine.active_meeting_id().as_deref() != Some(id) {
            return;
        }
        let status = match self.meetings.engine.lifecycle_state() {
            ow_core::MeetingState::Paused => "paused",
            ow_core::MeetingState::Ending | ow_core::MeetingState::Finalizing => "processing",
            ow_core::MeetingState::Ended => "completed",
            _ => "live",
        };
        self.meetings
            .insights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_owned(), enabled);
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status, "hasInsights": enabled }),
        );
    }

    /// Say who spoke one line, adding the person when the meeting does not know them yet.
    fn assign_line_speaker(&self, meeting: &str, line: &str, name: &str) -> ControllerResult<()> {
        if name.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Enter who said it.".to_owned(),
            ));
        }
        let known = self
            .meetings
            .repo
            .list_speakers(meeting)?
            .into_iter()
            .find(|s| s.display_name.eq_ignore_ascii_case(name));
        let speaker = match known {
            Some(speaker) => speaker,
            None => self.meetings.repo.upsert_speaker(UpsertSpeaker {
                meeting_id: meeting.to_owned(),
                speaker_key: format!("p_{}", &Uuid::new_v4().simple().to_string()[..12]),
                display_name: name.to_owned(),
                role: "participant".to_owned(),
                is_provisional: false,
                color: None,
            })?,
        };
        self.meetings.repo.assign_segment_speaker(
            line,
            Some(&speaker.id),
            Some(&speaker.display_name),
            true,
        )?;
        Ok(())
    }

    /// Edit a meeting's title, notes, one transcript line, or a speaker's name throughout.
    pub fn update_meeting(
        &self,
        id: &str,
        patch: MeetingUpdatePatch,
    ) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meetings.refinalize.is_busy(id) {
            return Err(ControllerError::Busy(
                "Wait for processing to finish before editing this meeting.".into(),
            ));
        }
        let Some(saved) = self.meetings.repo.get(id)? else {
            return Ok(None);
        };
        let live = self.meetings.engine.active_meeting_id().as_deref() == Some(id);
        if let Some(edit) = patch.reader_edit {
            if live
                || patch.title.is_some()
                || patch.notes.is_some()
                || patch.rename_speaker.is_some()
                || patch.edit_line.is_some()
                || patch.add_live_note.is_some()
                || patch.meeting_brief.is_some()
            {
                return Err(ControllerError::InvalidInput(
                    "Reader edits require a saved meeting and a single draft.".into(),
                ));
            }
            ow_meeting::state::reader::save(&self.meetings.repo, &saved, &edit)?;
            let detail = self.get_meeting_detail(id)?;
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "completed" }),
            );
            return Ok(detail);
        }
        if live && patch.notes.is_some() {
            return Err(ControllerError::InvalidInput(
                "Use a timestamped note while recording.".into(),
            ));
        }
        if patch.add_live_note.is_some()
            || patch.meeting_brief.is_some()
            || (live && patch.title.is_some())
        {
            self.meetings.engine.edit_live_meeting(
                id,
                patch.title.as_deref(),
                patch.meeting_brief.as_deref(),
                patch.add_live_note.as_deref(),
            )?;
        } else if let Some(title) = patch.title
            && !title.trim().is_empty()
        {
            self.meetings.repo.rename(id, title.trim())?;
        }
        if let Some(notes) = patch.notes {
            self.meetings.repo.save_user_notes(id, &notes)?;
        }

        if let Some(rename) = patch.rename_speaker
            && !rename.from.trim().is_empty()
            && !rename.to.trim().is_empty()
        {
            let speakers = self.meetings.repo.list_speakers(id).unwrap_or_default();
            for sp in speakers {
                if sp.display_name.eq_ignore_ascii_case(rename.from.trim())
                    || sp.speaker_key.eq_ignore_ascii_case(rename.from.trim())
                {
                    let _ = self.meetings.repo.rename_speaker(&sp.id, rename.to.trim());
                }
            }
        }

        if let Some(edit) = patch.edit_line {
            let known = self.meetings.repo.list_segments(id)?;
            if !known.iter().any(|s| s.id == edit.id) {
                return Err(ControllerError::NotFound(
                    "This meeting changed while you were editing. Reload it first.".to_owned(),
                ));
            }
            if let Some(text) = edit.text {
                self.meetings
                    .repo
                    .update_segment_text(&edit.id, text.trim())?;
            }
            if let Some(name) = edit.speaker.map(|s| s.trim().to_owned()) {
                self.assign_line_speaker(id, &edit.id, &name)?;
            }
        }

        let detail = self.get_meeting_detail(id)?;
        let status = detail
            .as_ref()
            .map(|d| d.status.as_str())
            .unwrap_or("completed");
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status }),
        );
        Ok(detail)
    }

    /// Delete a local meeting and its spool directory (`a28-delete-keeps-host-copy`).
    pub fn delete_meeting(&self, id: &str) -> ControllerResult<bool> {
        self.delete_meeting_with_recordings(id, true)
    }

    pub fn clear_past_meetings(
        &self,
        recordings: bool,
    ) -> ControllerResult<ow_meeting::recovery::ClearedMeetings> {
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Meeting)?;
        let result = ow_meeting::recovery::clear_past_meetings(
            &self.meeting_folders()?,
            &self.meetings.repo,
            &self.meetings.refinalize,
            recordings,
        )?;
        if !result.deleted.is_empty() {
            self.event_emitter.emit(
                "meeting:updated",
                json!({"meetingId": "", "deletedIds": result.deleted}),
            );
        }
        Ok(result)
    }

    pub fn delete_meeting_with_recordings(
        &self,
        id: &str,
        recordings: bool,
    ) -> ControllerResult<bool> {
        if self.meetings.refinalize.is_busy(id) {
            return Err(ControllerError::Busy(
                "Wait for processing to finish before deleting this meeting.".into(),
            ));
        }
        if self.meetings.engine.active_meeting_id().as_deref() == Some(id) {
            return Err(ControllerError::Busy(
                "Stop the active meeting before deleting it.".to_owned(),
            ));
        }
        if let Some(key) = ow_db::host_index::source(
            &self.database,
            ow_core::host_records::HostedKind::Meeting,
            id,
        )? {
            return self
                .remote_host_record_store
                .delete_indexed(&key)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()));
        }
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Meeting)?;
        let _claim = self.meetings.refinalize.claim(id)?;
        let Some(meeting) = self.meetings.repo.get(id)? else {
            return Ok(false);
        };
        let deleted = ow_meeting::recovery::delete_meeting_with_recordings(
            &self.meeting_folders()?,
            &self.meetings.repo,
            id,
            meeting
                .spool_dir
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(std::path::Path::new),
            recordings,
        )?;
        if deleted {
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": "completed", "deleted": true }),
            );
        }
        Ok(deleted)
    }

    fn build_meeting_state_for_export(&self, m: &StoredMeeting) -> MeetingState {
        let mut state = MeetingStateStore::open_from_db(Arc::clone(&self.meetings.repo), &m.id)
            .map(|store| store.snapshot())
            .unwrap_or_else(|_| MeetingState::new(&m.id, &m.title));
        if state.rolling_summary.is_empty() {
            state.rolling_summary.clone_from(&m.summary);
        }
        state.edited_notes = ow_meeting::state::editable_notes(m, &state.topic);
        state
    }

    fn stored_segments_for_meeting(
        &self,
        id: &str,
        original: bool,
    ) -> ControllerResult<Vec<StoredSegment>> {
        let raw = if original {
            self.meetings.repo.list_segments(id)?
        } else {
            self.meetings.repo.displayed_segments(id)?
        };
        let keys = ow_meeting::state::speaker_keys(&self.meetings.repo, id)?;
        Ok(raw
            .into_iter()
            .map(|seg| StoredSegment {
                id: seg.id,
                seq: seg.seq,
                start_s: seg.start_ms as f64 / 1000.0,
                end_s: seg.end_ms as f64 / 1000.0,
                text: seg.text,
                channel: seg.channel,
                speaker_participant_id: seg.speaker_id.and_then(|id| keys.get(&id).cloned()),
                speaker_label: seg.speaker_label,
                speaker_pinned: seg.speaker_pinned,
                speaker_source: if seg.speaker_pinned {
                    "human"
                } else {
                    "channel"
                }
                .into(),
            })
            .collect())
    }

    /// Export a meeting as Markdown, Transcript TXT, JSON, or ZIP archive (`ow_meeting::export`).
    pub fn export_meeting(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
    ) -> ControllerResult<MeetingExportOutcome> {
        let m = self
            .meetings
            .repo
            .get_by_origin(id, ow_db::OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound(format!("Meeting `{id}` not found")))?;
        let segments =
            self.stored_segments_for_meeting(id, format.trim().eq_ignore_ascii_case("json"))?;
        let state = self.build_meeting_state_for_export(&m);

        let fmt_lower = format.trim().to_ascii_lowercase();
        let safe_title = sanitize_filename(&m.title);
        let export_dir = self.save_folders().meetings.join("exports");
        fs::create_dir_all(&export_dir)?;

        if fmt_lower == "zip" {
            let dest = output_path
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| export_dir.join(format!("{safe_title}.zip")));
            let _count = export_bulk_zip(&[(state, segments)], MeetingExportFmt::Markdown, &dest)?;
            let bytes_written = fs::metadata(&dest).map_or(0, |meta| meta.len());
            let file_name = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{safe_title}.zip"));
            return Ok(MeetingExportOutcome {
                meeting_id: m.id,
                format: "zip".to_owned(),
                output_path: dest.display().to_string(),
                file_name,
                bytes_written,
                content: None,
            });
        }

        let export_fmt = MeetingExportFmt::parse(&fmt_lower).ok_or_else(|| {
            ControllerError::InvalidInput(format!("Unsupported meeting export format: {format}"))
        })?;
        let ext = match export_fmt {
            MeetingExportFmt::Markdown => "md",
            MeetingExportFmt::Txt => "txt",
            MeetingExportFmt::Json => "json",
        };
        let content = if export_fmt == MeetingExportFmt::Json {
            ow_meeting::export::export_json_from_raw(&state, segments, &m)?
        } else {
            export_meeting(export_fmt, &state, &segments)?
        };
        let dest = output_path
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| export_dir.join(format!("{safe_title}.{ext}")));
        fs::write(&dest, content.as_bytes())?;
        let file_name = dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{safe_title}.{ext}"));

        Ok(MeetingExportOutcome {
            meeting_id: m.id,
            format: ext.to_owned(),
            output_path: dest.display().to_string(),
            file_name,
            bytes_written: content.len() as u64,
            content: Some(content),
        })
    }

    /// Scan current and retained recordings for meetings that can be recovered or discarded.
    pub fn list_recoverable_meetings(&self) -> ControllerResult<Vec<RecoverableMeeting>> {
        let found = self.interrupted_meetings()?;
        let mut out = Vec::with_capacity(found.len());
        for item in found {
            let row = self.meetings.repo.get(&item.meeting_id)?;
            let (title, started_at) = match row {
                Some(m) => (m.title, m.started_at.to_rfc3339()),
                None => (item.title, item.started_at),
            };
            let audio_bytes = if item.unavailable {
                0
            } else {
                fs::read_dir(&item.spool_dir)
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            };
            out.push(RecoverableMeeting {
                id: item.meeting_id,
                title,
                started_at,
                spool_path: item.spool_dir.display().to_string(),
                audio_bytes,
                unavailable: item.unavailable,
            });
        }
        Ok(out)
    }

    fn interrupted_meetings(
        &self,
    ) -> ControllerResult<Vec<ow_meeting::recovery::InterruptedMeeting>> {
        // A live spool and a crashed spool both have an "active" manifest.
        // During startup the new ID may not yet be visible on the session.
        if self.meetings.engine.lifecycle_state() == ow_core::MeetingState::Starting {
            return Ok(Vec::new());
        }
        let active = self.meetings.engine.active_meeting_id();
        let mut found = scan_profile_meetings(
            &self.meeting_folders()?,
            &self.meetings.repo,
            active.as_deref(),
        )?;
        // Capture could have started while we were inspecting other folders.
        if self.meetings.engine.lifecycle_state() == ow_core::MeetingState::Starting {
            return Ok(Vec::new());
        }
        if let Some(active) = self.meetings.engine.active_meeting_id() {
            found.retain(|item| item.meeting_id != active);
        }
        Ok(found)
    }

    /// Recover or discard an interrupted meeting found in the spool directory.
    pub fn resolve_recoverable_meeting(
        &self,
        id: &str,
        action: &str,
    ) -> ControllerResult<ResolveRecoverableMeetingResult> {
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Meeting)?;
        let _claim = self.meetings.refinalize.claim(id)?;
        let found = self.interrupted_meetings()?;
        let Some(target) = found.into_iter().find(|m| m.meeting_id == id) else {
            return Ok(ResolveRecoverableMeetingResult {
                ok: false,
                message: format!("No recoverable meeting found with id `{id}`."),
                detail: None,
            });
        };

        if target.unavailable {
            return Ok(ResolveRecoverableMeetingResult {
                ok: false,
                message: ow_meeting::recovery::RECONNECT.into(),
                detail: None,
            });
        }
        match action.trim().to_ascii_lowercase().as_str() {
            "discard" => {
                delete_local_meeting(
                    &self.meeting_folders()?,
                    &self.meetings.repo,
                    id,
                    Some(&target.spool_dir),
                )?;
                self.event_emitter.emit(
                    "meeting:updated",
                    json!({ "meetingId": id, "status": "completed", "deleted": true }),
                );
                Ok(ResolveRecoverableMeetingResult {
                    ok: true,
                    message: "Discarded interrupted meeting recording.".to_owned(),
                    detail: None,
                })
            }
            "recover" => {
                let asr = self.saved_meeting_worker();
                let cancel = self.root_speech_cancel.token();
                let outcome = recover_with_optional_speech(
                    &target,
                    Arc::clone(&self.meetings.repo),
                    asr.as_ref(),
                    &cancel,
                )?;
                let detail = self.get_meeting_detail(id)?;
                self.event_emitter.emit(
                    "meeting:updated",
                    json!({ "meetingId": id, "status": "completed" }),
                );
                Ok(ResolveRecoverableMeetingResult {
                    ok: true,
                    message: if asr.is_some() {
                        format!(
                            "Recovered meeting ({} salvaged segments).",
                            outcome.recovered_segments
                        )
                    } else {
                        "Recovered the recording and existing transcript. Transcribing saved audio requires the full edition of RustyWhisper.".into()
                    },
                    detail,
                })
            }
            other => Err(ControllerError::InvalidInput(format!(
                "Unsupported recovery action: {other} (expected 'recover' or 'discard')"
            ))),
        }
    }

    /// Report scan errors separately so the studio can offer a retry.
    pub fn notify_recoverable_meetings_if_any(&self) {
        let payload = match self.list_recoverable_meetings() {
            Ok(list) if list.is_empty() => return,
            Ok(list) => json!({ "count": list.len(), "meetings": list }),
            Err(error) => json!({ "count": 0, "meetings": [], "error": error.to_string() }),
        };
        self.event_emitter.emit("meeting:recoverable", payload);
    }
}
