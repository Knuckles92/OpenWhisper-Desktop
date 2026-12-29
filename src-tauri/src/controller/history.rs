//! Saved dictations, their annotations and statistics.

use super::*;

use chrono::Utc;
use ow_db::backup::GateActivity;
use ow_db::{HistoryFilter, NewHistoryEntry, StatRecordInput, StatsFilter};
use ow_engine::backend::TranscribeOptions;
use ow_engine::scheduler::{SpeechJob, SpeechLane};
use serde_json::{Value, json};
use std::path::Path;
use tracing::warn;

pub(crate) fn db_history_to_ui(e: DbHistory) -> UiHistoryEntry {
    let source_name = e.source_name();
    let text = e.effective_text().to_owned();
    let title = e.title.clone().unwrap_or_else(|| e.preview());
    let version = e.version();
    let cleaned_up = !e.show_original
        && e.cleaned_text
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
    let ai_text = if e.show_original {
        e.cleaned_text
    } else {
        None
    };
    let source = match e.source.as_str() {
        "upload" | "file" => "upload".to_owned(),
        "meeting" => "meeting".to_owned(),
        "command" => "command".to_owned(),
        "failed_recording" => "failed_recording".to_owned(),
        _ => "dictation".to_owned(),
    };

    UiHistoryEntry {
        dictation_stats: None,
        source_name,
        id: e.id,
        origin_device_id: None,
        origin_device_name: None,
        reference: None,
        title,
        text,
        raw_text: e.raw_text,
        version,
        ai_text,
        created_at: e.created_at.to_rfc3339(),
        duration_ms: e.duration_ms.unwrap_or(0),
        word_count: e.word_count,
        source,
        model_id: e.model.unwrap_or_default(),
        app_context: e.app_name,
        tags: e.tags,
        starred: e.starred,
        cleaned_up,
        annotations: None,
        audio_path: e.audio_path,
    }
}

fn parse_export_format(format: &str) -> ControllerResult<ExportFormat> {
    match format.trim().to_ascii_lowercase().as_str() {
        "txt" | "text" => Ok(ExportFormat::Txt),
        "md" | "markdown" => Ok(ExportFormat::Markdown),
        "json" => Ok(ExportFormat::Json),
        "csv" => Ok(ExportFormat::Csv),
        "srt" => Ok(ExportFormat::Srt),
        "vtt" => Ok(ExportFormat::Vtt),
        other => Err(ControllerError::InvalidInput(format!(
            "Unsupported history export format: {other}"
        ))),
    }
}

impl AppController {
    pub(super) fn reference(&self, kind: RecordKind, id: &str) -> Option<String> {
        RefRepository::new(self.database.clone())
            .get(kind, id)
            .ok()
            .flatten()
    }

    pub(super) fn hosted_audio(
        &self,
        origin: &host_index::RecordOrigin,
        kind: HostedKind,
    ) -> Option<String> {
        if kind == HostedKind::Dictation && origin.audio.is_none() {
            return None;
        }
        let key = HostedKey {
            kind,
            owner: origin.device.clone(),
            record: origin.record.clone()?,
        };
        let settings = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folders = ow_remote::host_folders::HostFolders::from_settings(&self.paths, &settings);
        drop(settings);
        folders
            .indexed_audio(&key, origin.audio.as_deref())
            .map(|path| path.display().to_string())
    }

    pub(super) fn history_to_ui(&self, entry: DbHistory) -> UiHistoryEntry {
        let origin = host_index::origin(entry.metadata_json.as_deref());
        let mut ui = db_history_to_ui(entry);
        if let Some(origin) = origin {
            ui.audio_path = self.hosted_audio(&origin, HostedKind::Dictation);
            ui.origin_device_id = Some(origin.device);
            ui.origin_device_name = Some(origin.name);
        } else {
            ui.reference = self.reference(RecordKind::Transcription, &ui.id);
        }
        ui
    }

    fn load_annotation_map(&self, ids: &[&str]) -> HashMap<String, String> {
        if ids.is_empty() {
            return HashMap::new();
        }
        let Ok(list) = self
            .history_repo
            .list_annotations("transcription", Some(ids))
        else {
            return HashMap::new();
        };
        list.into_iter()
            .filter_map(|ann| {
                let text = ann
                    .notes
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| ann.summary.filter(|s| !s.trim().is_empty()))?;
                Some((ann.record_id, text))
            })
            .collect()
    }

    fn load_single_annotation(&self, id: &str) -> Option<String> {
        let ann = self
            .history_repo
            .get_annotation("transcription", id)
            .ok()??;
        ann.notes
            .filter(|s| !s.trim().is_empty())
            .or_else(|| ann.summary.filter(|s| !s.trim().is_empty()))
    }

    pub fn query_history(&self, query: UiHistoryQuery) -> ControllerResult<Vec<UiHistoryEntry>> {
        let source = query.source.filter(|s| !s.trim().is_empty() && s != "all");
        let filter = HistoryFilter {
            source,
            tag: query.tag.filter(|t| !t.trim().is_empty()),
            from: None,
            to: None,
            starred: query.starred_only.filter(|&b| b),
            archived: Some(false),
            has_audio: None,
            app_name: None,
            limit: query.limit.unwrap_or(100),
            offset: query.offset.unwrap_or(0),
        };

        let search = query.search.unwrap_or_default();
        let origin = if query.local_only {
            OriginFilter::LocalOnly
        } else {
            OriginFilter::All
        };
        let entries = self
            .history_repo
            .list_matching(&filter, origin, &search)?
            .entries;
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        let mut annotations = self.load_annotation_map(&ids);
        Ok(entries
            .into_iter()
            .map(|e| {
                let ann = annotations.remove(&e.id);
                let mut ui = self.history_to_ui(e);
                ui.annotations = ann;
                ui
            })
            .collect())
    }

    pub fn get_history_entry(&self, id: &str) -> ControllerResult<Option<UiHistoryEntry>> {
        let Some(entry) = self.history_repo.get_by_origin(id, OriginFilter::All)? else {
            return Ok(None);
        };
        let mut ui = self.history_to_ui(entry);
        ui.annotations = self.load_single_annotation(id);
        Ok(Some(ui))
    }

    pub fn update_history_entry(
        &self,
        id: &str,
        patch: UiHistoryEntryPatch,
    ) -> ControllerResult<Option<UiHistoryEntry>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let updated = self.history_repo.update(
            id,
            HistoryUpdate {
                version: patch.version,
                title: patch.title.map(Some),
                tags: patch.tags,
                starred: patch.starred,
                ..HistoryUpdate::default()
            },
        )?;
        let mut ui = self.history_to_ui(updated);
        if let Some(notes) = patch.annotations {
            let _ = self.history_repo.save_annotation(
                "transcription",
                id,
                AnnotationInput {
                    summary: None,
                    notes: Some(notes.clone()),
                    tags: Vec::new(),
                    external_refs: Vec::new(),
                    author: Some("user".to_owned()),
                },
            );
            ui.annotations = Some(notes);
        } else {
            ui.annotations = self.load_single_annotation(id);
        }
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(Some(ui))
    }

    pub fn retitle_history_entry(
        &self,
        id: &str,
        title: &str,
    ) -> ControllerResult<Option<UiHistoryEntry>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let updated = self.history_repo.retitle(id, title)?;
        let mut ui = self.history_to_ui(updated);
        ui.annotations = self.load_single_annotation(id);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(Some(ui))
    }

    pub fn annotate_history_entry(
        &self,
        id: &str,
        summary: Option<String>,
        notes: Option<String>,
        tags: Option<Vec<String>>,
    ) -> ControllerResult<Option<RecordAnnotation>> {
        if self.history_repo.get(id)?.is_none() {
            return Ok(None);
        }
        let ann = self.history_repo.save_annotation(
            "transcription",
            id,
            AnnotationInput {
                summary,
                notes,
                tags: tags.unwrap_or_default(),
                external_refs: Vec::new(),
                author: Some("user".to_owned()),
            },
        )?;
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "updated", "entryId": id }),
        );
        Ok(ann)
    }

    /// Retry a saved local clip in place. Never paste into whichever app now has focus.
    pub fn retry_recording(&self, id: &str) -> ControllerResult<UiHistoryEntry> {
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let entry = self
            .history_repo
            .get(id)?
            .ok_or_else(|| ControllerError::NotFound(id.to_owned()))?;
        if entry.source != "failed_recording" {
            return Err(ControllerError::InvalidInput(
                "This recording has already been transcribed.".into(),
            ));
        }
        let path =
            entry.audio_path.as_deref().map(Path::new).ok_or_else(|| {
                ControllerError::NotFound("Recording is no longer available.".into())
            })?;
        // Recordings stay where they were when a save folder changes, so check the file itself.
        let is_recording = path.symlink_metadata()?.is_file()
            && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("recording_") && n.to_ascii_lowercase().ends_with(".wav")
            });
        if !is_recording {
            return Err(ControllerError::InvalidInput(
                "Recording is outside this profile.".into(),
            ));
        }
        let runtime = self.get_runtime_status();
        if !runtime.ready {
            return Err(ControllerError::Busy(runtime.message));
        }
        let settings = self.get_settings();
        if !catalog::is_local_backend(&settings.selected_backend) {
            return Err(ControllerError::InvalidInput(
                "Select a local model to retry saved recordings.".into(),
            ));
        }
        let lease = self
            .speech_scheduler
            .try_acquire_lease(
                SpeechLane::Dictation,
                id.to_owned(),
                ClaimGates {
                    recorder_busy: self.get_dictation_state() != DictationState::Idle,
                    host_update_active: self.backup_gate.maintenance_active(),
                    shutting_down: self.is_shutting_down(),
                    ..Default::default()
                },
            )
            .map_err(|e| ControllerError::Busy(e.to_string()))?;
        let transcript = self
            .speech_scheduler
            .submit(SpeechJob {
                lane: SpeechLane::Dictation,
                pcm_16k: ow_audio::read_wav_as_16k_mono_f32(path)?,
                options: TranscribeOptions {
                    language: Some(settings.language.clone()),
                    phrases: self.recognition_phrases(),
                    ..Default::default()
                },
                coalesce_key: None,
                progress_cb: None,
            })
            .wait()?;
        lease.settle();
        let text = transcript.text.trim();
        if text.is_empty() {
            return Err(ControllerError::InvalidInput(
                "No speech detected. Recording kept for retry.".into(),
            ));
        }
        let clean = self.prepare_personalized_text(text, None)?.local().plain;
        let changed = clean != text;
        let saved = self.history_repo.update(
            id,
            HistoryUpdate {
                source: Some("dictation".into()),
                raw_text: Some(text.to_owned()),
                cleaned_text: Some(changed.then_some(clean)),
                language: Some(Some(settings.language)),
                engine: Some(Some(runtime.runtime_name)),
                model: Some(runtime.loaded_model_id),
                ..Default::default()
            },
        )?;
        if let Err(err) = self
            .stats_repo
            .record(StatRecordInput::from_history_entry(&saved))
        {
            warn!("Cannot update usage statistics: {err}");
        }
        let entry = self.history_to_ui(saved);
        self.event_emitter
            .emit("openwhisper://history-added", json!(entry));
        self.event_emitter
            .emit("history:changed", json!({"action":"updated","entryId":id}));
        Ok(entry)
    }

    pub fn delete_history_entry(&self, id: &str) -> ControllerResult<bool> {
        if let Some(key) = host_index::source(&self.database, HostedKind::Dictation, id)? {
            return self
                .remote_host_record_store
                .delete_indexed(&key)
                .map_err(|e| ControllerError::InvalidInput(e.to_string()));
        }
        let Some(entry) = self.history_repo.get(id)? else {
            return Ok(false);
        };
        let audio = entry.audio_path;
        let deleted = self.history_repo.delete(id)?;
        if deleted {
            self.recent_dictation.forget(id);
        }
        if deleted && let Some(path) = audio {
            self.history_repo.remove_unreferenced_recording(
                Path::new(&path).parent().unwrap_or(Path::new("")),
                Path::new(&path),
            )?;
        }
        // Always purge replayable events referencing this history entry from the EventBus.
        self.event_bus.forget_replayable_events(id);
        if deleted {
            self.event_emitter.emit(
                "history:changed",
                json!({ "action": "deleted", "entryId": id }),
            );
        }
        Ok(deleted)
    }

    pub fn export_history(
        &self,
        format: &str,
        ids: Option<Vec<String>>,
    ) -> ControllerResult<String> {
        let fmt = parse_export_format(format)?;
        let entries = if let Some(ids) = ids {
            let mut list = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(entry) = self.history_repo.get(&id)? {
                    list.push(entry);
                }
            }
            list
        } else {
            self.history_repo
                .list(&HistoryFilter {
                    limit: 1000,
                    ..HistoryFilter::default()
                })?
                .entries
        };
        let exported = export_entries(&entries, fmt, &ExportOptions::default())?;
        Ok(exported)
    }

    /// Save a Scratchpad note directly as a persisted history entry and record dictation stats.
    pub fn save_scratchpad_entry(
        &self,
        title: String,
        text: String,
    ) -> ControllerResult<UiHistoryEntry> {
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ControllerError::InvalidInput(
                "Scratchpad text must not be empty.".to_owned(),
            ));
        }
        let clean_title = title.trim().to_owned();
        let saved = self.history_repo.insert(NewHistoryEntry {
            id: None,
            created_at: Some(Utc::now()),
            raw_text: trimmed.clone(),
            cleaned_text: Some(trimmed),
            show_original: false,
            title: (!clean_title.is_empty()).then_some(clean_title),
            source: Some("dictation".to_owned()),
            duration_ms: Some(0),
            word_count: None,
            engine: None,
            model: Some("scratchpad".to_owned()),
            language: None,
            app_name: Some("OpenWhisper Scratchpad".to_owned()),
            window_title: None,
            audio_path: None,
            tags: vec!["scratchpad".to_owned()],
            starred: false,
            archived: false,
            metadata_json: None,
        })?;
        let _ = self
            .stats_repo
            .record(StatRecordInput::from_history_entry(&saved))?;
        let ui_entry = self.history_to_ui(saved);
        let entry_val = serde_json::to_value(&ui_entry).unwrap_or(Value::Null);
        self.event_emitter
            .emit("openwhisper://history-added", entry_val);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "created", "entryId": ui_entry.id }),
        );
        Ok(ui_entry)
    }

    pub fn get_stats_summary(&self) -> ControllerResult<UiStatsSummary> {
        let today = Utc::now().date_naive();
        let summary = self
            .stats_repo
            .summary(&StatsFilter::default(), today, 10)?;
        let today_words = summary
            .per_day
            .iter()
            .find(|d| d.date == today)
            .map_or(0, |d| d.words);
        let storage_used_mb = directory_size_bytes(&self.paths.data_dir) / (1024 * 1024);

        Ok(UiStatsSummary {
            total_dictations: summary.total_entries,
            today_words,
            total_words: summary.total_words,
            average_wpm: summary.average_wpm,
            time_saved_minutes: summary.estimated_minutes_saved.round() as i64,
            streak_days: summary.streak.current_days,
            storage_used_mb,
        })
    }

    /// Real per-application dictation breakdown directly from SQLite `dictation_stats`.
    pub fn get_app_breakdown_stats(&self) -> ControllerResult<Vec<UiAppUsageBreakdown>> {
        let rows = self.stats_repo.app_breakdown(&StatsFilter::default(), 0)?;
        Ok(rows
            .into_iter()
            .map(|r| UiAppUsageBreakdown {
                app_name: r.app_name,
                words: r.words,
                dictations: r.dictations,
                percentage: r.percentage,
            })
            .collect())
    }
}
