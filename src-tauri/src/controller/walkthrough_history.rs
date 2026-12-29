//! Connect the spoken board to the same History, statistics and event
//! destinations as a dictation. Write-ups never replace this transcript.

use super::*;

impl AppController {
    pub(super) fn save_walkthrough_history(
        &self,
        detail: &UiWalkthroughDetail,
        raw: String,
        text: &str,
        public_samples: &[i16],
        user_started: bool,
    ) -> ControllerResult<()> {
        // A document failure can leave a recoverable draft with a History
        // entry. Retrying must not duplicate the transcript or overwrite edits.
        let id = format!("walkthrough-{}", detail.id);
        if self.history_repo.contains_id(&id)? {
            return Ok(());
        }
        let ui = self.get_settings();
        let root = self.save_folders().recordings;
        let path = root.join(format!("recording_{}.wav", Uuid::new_v4()));
        let retained = !public_samples.is_empty()
            && ow_audio::wav::write_wav_atomic_with_origination(
                &path,
                public_samples,
                16_000,
                1,
                None,
            )
            .inspect_err(|e| warn!("Cannot retain walkthrough recording: {e}"))
            .is_ok();
        let duration = public_samples.len() as f64 / 16_000.;
        let title = detail
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        let changed = text != raw;
        let saved = self
            .history_repo
            .insert_walkthrough(
                &detail.id,
                NewHistoryEntry {
                    id: Some(id.clone()),
                    title: Some(title),
                    raw_text: raw,
                    cleaned_text: changed.then(|| text.to_owned()),
                    engine: Some(ui.selected_backend),
                    model: Some(ui.selected_model_id),
                    language: Some(ui.language.clone()),
                    duration_ms: Some((duration * 1000.).round() as i64),
                    audio_path: retained.then(|| path.to_string_lossy().into_owned()),
                    metadata_json: Some(
                        json!({"source_name":"Walkthrough", "walkthrough_id":detail.id})
                            .to_string(),
                    ),
                    ..Default::default()
                },
            )
            .inspect_err(|_| {
                if retained {
                    let _ = self
                        .history_repo
                        .remove_unreferenced_recording(&root, &path);
                }
            })?;
        let mut stats = StatRecordInput::from_history_entry(&saved);
        stats.shots = detail.shot_count as i64;
        if let Err(e) = self.stats_repo.record(stats) {
            warn!("Cannot save walkthrough statistics: {e}");
        }
        if let Err(e) = self
            .history_repo
            .enforce_retention(&root, &self.core_settings_snapshot().audio)
        {
            warn!("Cannot apply recording limits: {e}");
        }
        let job_id = JobId::from(detail.id.clone());
        self.publish_event(
            AppEvent::TranscriptionCompleted {
                job_id: job_id.clone(),
                mode: "walkthrough".into(),
                routed: false,
                action_id: None,
                source: if user_started {
                    JobSource::Ui
                } else {
                    JobSource::Mcp
                },
                text: text.to_owned(),
                raw_text: changed.then(|| saved.raw_text.clone()),
                language: ui.language,
                app: None,
                cleanup: None,
                audio_s: Some(duration),
            },
            Some(vec![id.clone()]),
        );
        self.publish_event(
            AppEvent::HistorySaved {
                job_id,
                record_id: id.clone(),
                kind: "transcription".into(),
            },
            Some(vec![id.clone()]),
        );
        self.emit_ui_event(
            "openwhisper://history-added",
            json!(self.history_to_ui(saved)),
        );
        self.emit_ui_event("history:changed", json!({"action":"created","entryId":id}));
        Ok(())
    }
}
