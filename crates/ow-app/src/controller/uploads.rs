//! Transcribing uploaded files.

use super::*;

use chrono::Utc;
use ow_db::backup::GateActivity;
use ow_db::{NewHistoryEntry, StatRecordInput};
use ow_engine::backend::{ProgressUpdate, TranscribeOptions};
use ow_engine::scheduler::{SpeechJob, SpeechLane};
use ow_remote::client::RemoteConnection;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use tracing::warn;
use uuid::Uuid;

fn upload_progress(
    id: &str,
    update: &ProgressUpdate,
    show: bool,
    offset: f64,
    length: f64,
    total: Option<f64>,
) -> Option<Value> {
    let progress = match (update.fraction, total) {
        (Some(fraction), Some(seconds)) if show && seconds > 0.0 => {
            let done = offset + f64::from(fraction) * length;
            10 + (84. * (done / seconds).clamp(0., 1.)) as u8
        }
        // Keep the split and resume notices even without a position.
        (None | Some(0.), _) if update.split.is_some() => 10,
        _ => return None,
    };
    let mut payload = json!({"jobId":id,"status":"transcribing","progress":progress});
    if let Some(split) = update.split {
        payload["splitSizeMb"] = json!(split.size_mb);
        payload["splitChunks"] = json!(split.chunks);
    }
    Some(payload)
}

impl AppController {
    #[must_use]
    pub fn list_upload_jobs(&self) -> Vec<UiUploadJob> {
        self.upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(job, cancel)| {
                let mut snapshot = job.clone();
                if cancel.is_canceled() {
                    snapshot.status = "canceling".into();
                }
                snapshot
            })
            .collect()
    }

    fn publish_upload(&self, job: &UiUploadJob) {
        let mut queue = self
            .upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((row, cancel)) = queue.iter_mut().find(|(row, _)| row.id == job.id) {
            if cancel.is_canceled() {
                return;
            }
            row.clone_from(job);
        } else {
            return;
        }
        drop(queue);
        self.event_emitter.emit(
            "upload:progress",
            json!({
                "jobId":job.id,"status":job.status,"progress":job.progress,
                "fileName":job.file_name, "durationSec":job.duration_sec,
                "fileSizeBytes":job.file_size_bytes, "combined":job.combined,
                "transcript":job.transcript,"rawTranscript":job.raw_transcript,"error":job.error,
                "sourcePart":job.source_part,"cleanupApplied":job.cleanup_applied,
            }),
        );
    }

    pub fn enqueue_upload_files(
        &self,
        files: Vec<UiUploadFileInput>,
        model_id: String,
    ) -> ControllerResult<Vec<UiUploadJob>> {
        self.enqueue_upload_batch(files, model_id, Default::default())
    }

    pub fn enqueue_upload_batch(
        &self,
        files: Vec<UiUploadFileInput>,
        model_id: String,
        options: ow_engine::batch::UploadOptions,
    ) -> ControllerResult<Vec<UiUploadJob>> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "RustyWhisper is shutting down.".to_owned(),
            ));
        }
        let _activity = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        let profile = match options.profile_id.trim() {
            "" | "standard-cleanup" => None,
            id => Some(
                find_cleanup_profile(&self.core_settings_snapshot(), id).ok_or_else(|| {
                    ControllerError::NotFound("Cleanup profile no longer exists.".to_owned())
                })?,
            ),
        };
        let request = options.request(files.iter().map(|file| file.file_name.clone()));
        let group_cancel = request.combine().then(CancellationSource::new);
        let mut batch = {
            let _change = self
                .runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.check_desktop_maintenance()?;
            self.check_rule_idle()?;
            let settings = self.get_settings();
            if runtime_discovery::normalize_component_id(&model_id) != settings.selected_model_id {
                return Err(ControllerError::InvalidInput(
                    "The selected speech model changed. Check the provider before uploading."
                        .into(),
                ));
            }
            let status = self.get_runtime_status();
            if !status.ready {
                return Err(ControllerError::Busy(status.message));
            }
            let batch: Vec<_> = files
                .into_iter()
                .map(|file| {
                    let job = UiUploadJob {
                        id: format!(
                            "upl-{}",
                            file.request_id
                                .as_deref()
                                .and_then(|id| Uuid::parse_str(id).ok())
                                .unwrap_or_else(Uuid::new_v4)
                        ),
                        file_name: file.file_name,
                        file_size_bytes: file.file_size_bytes,
                        duration_sec: None,
                        combined: request.combine(),
                        raw_transcript: None,
                        source_part: None,
                        cleanup_applied: false,
                        status: "queued".into(),
                        progress: 0,
                        model_id: settings.selected_model_id.clone(),
                        transcript: None,
                        error: None,
                        created_at: Utc::now().to_rfc3339(),
                    };
                    (
                        job,
                        group_cancel.clone().unwrap_or_default(),
                        file.file_path,
                    )
                })
                .collect();
            let mut jobs = self
                .upload_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut ids: std::collections::HashSet<_> =
                jobs.iter().map(|(job, _)| &job.id).collect();
            if batch.iter().any(|(job, _, _)| !ids.insert(&job.id)) {
                return Err(ControllerError::InvalidInput(
                    "Duplicate upload request.".into(),
                ));
            }
            jobs.splice(
                0..0,
                batch
                    .iter()
                    .map(|(job, cancel, _)| (job.clone(), cancel.clone())),
            );
            batch
        };
        for (job, _, _) in &batch {
            self.publish_upload(job);
        }
        let mut created = Vec::with_capacity(batch.len());
        for group in request.groups() {
            let cancel = self
                .root_speech_cancel
                .token()
                .linked(&batch[group.start].1);
            let last = group.end - 1;
            let result = request
                .transcribe_group(group.clone(), |index| {
                    cancel.check().map_err(|err| err.to_string())?;
                    let (job, _, path) = &mut batch[index];
                    job.status = "transcribing".into();
                    job.progress = 5;
                    self.publish_upload(job);
                    let path = path
                        .as_deref()
                        .map(Path::new)
                        .filter(|p| p.is_file())
                        .ok_or("File unavailable. Browse to select the recording again.")?;
                    if let Ok(meta) = path.metadata() {
                        job.file_size_bytes = meta.len();
                    }
                    let (text, duration_s) = self.transcribe_upload_path(
                        path,
                        &job.id,
                        &cancel,
                        options.decode_on_host,
                    )?;
                    job.duration_sec = Some(duration_s);
                    job.progress = 95;
                    self.publish_upload(job);
                    // Keep source boundaries even when a file contains blank lines.
                    // Publish them only after all parts have decoded successfully.
                    if job.combined {
                        job.source_part = Some(text.trim().to_owned());
                    }
                    Ok(ow_engine::batch::DecodedPart {
                        text,
                        duration_s,
                        file_size: job.file_size_bytes,
                    })
                })
                .and_then(|transcript| {
                    let (job, _, path) = &mut batch[last];
                    let (text, entry_id) = self.finish_upload(
                        job,
                        path.as_deref(),
                        &transcript,
                        profile.as_ref(),
                        !options.profile_id.trim().is_empty(),
                        &cancel,
                    )?;
                    if let Some(eid) = entry_id {
                        self.event_emitter
                            .emit("history:changed", json!({"action":"created","entryId":eid}));
                    }
                    // A combined transcript belongs to the batch. Only carry it once over IPC.
                    job.transcript = Some(text);
                    job.raw_transcript = Some(transcript.raw_text);
                    Ok(())
                });
            if cancel.is_canceled() {
                let canceled = &batch[group];
                let ids: std::collections::HashSet<_> =
                    canceled.iter().map(|(job, _, _)| &job.id).collect();
                self.upload_jobs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|(row, _)| !ids.contains(&row.id));
                // A Stop request only signals the worker. Notify a re-opened
                // queue too, once the worker has released the pinned route.
                for (job, _, _) in canceled {
                    self.event_emitter.emit(
                        "upload:progress",
                        json!({"jobId": job.id, "status": "stopped", "progress": job.progress}),
                    );
                }
                continue;
            }
            for (job, _, _) in &mut batch[group] {
                match &result {
                    Ok(()) => {
                        job.status = "completed".into();
                        job.progress = 100;
                    }
                    Err(error) => {
                        job.status = "failed".into();
                        job.source_part = None;
                        job.error = Some(error.clone());
                    }
                }
                self.publish_upload(job);
                created.push(job.clone());
            }
        }
        Ok(created)
    }

    pub fn remove_upload_job(&self, id: &str) -> bool {
        let mut jobs = self
            .upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pos) = jobs.iter().position(|(job, _)| job.id == id) else {
            return false;
        };
        let (job, cancel) = &jobs[pos];
        if matches!(job.status.as_str(), "queued" | "transcribing") {
            // Keep the route pinned until the worker observes cancellation.
            cancel.cancel();
        } else {
            jobs.remove(pos);
        }
        true
    }

    /// Ask for a folder with the native picker; `None` when canceled.
    pub fn pick_folder(&self) -> ControllerResult<Option<String>> {
        Ok(self
            .file_picker
            .pick_folder()
            .map_err(ControllerError::InvalidInput)?
            .map(|path| path.display().to_string()))
    }

    /// Invoke the native OS file picker and return selected audio/video file descriptors with paths.
    pub fn pick_upload_files(&self) -> ControllerResult<Vec<UiUploadFileInput>> {
        let paths = self
            .file_picker
            .pick_audio_video_files()
            .map_err(ControllerError::InvalidInput)?;
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let file_name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            let file_size_bytes = fs::metadata(&p).map_or(0, |m| m.len());
            out.push(UiUploadFileInput {
                request_id: None,
                file_name,
                file_size_bytes,
                file_path: Some(p.display().to_string()),
            });
        }
        Ok(out)
    }

    /// The queue pins the selected route for the lifetime of this upload.
    pub(crate) fn transcribe_upload_path(
        &self,
        path: &Path,
        job_id: &str,
        cancel: &ow_engine::CancellationToken,
        decode_on_host: bool,
    ) -> Result<(String, f64), String> {
        cancel.check().map_err(|e| e.to_string())?;
        use ow_audio::media::{DecodeMode, decode_media};
        let settings = self.core_settings_snapshot();
        let lang = settings.speech.local_asr_language.trim();
        let phrases = self.recognition_phrases();
        if decode_on_host {
            if self.speech_router.active_route() != crate::speech_router::ActiveSpeechRoute::Remote
            {
                return Err("Select the paired engine before sending original files.".into());
            }
            let (pairing, token) = self
                .load_active_remote_pairing_and_token()
                .ok_or("The paired host is unavailable.")?;
            let path = path.to_path_buf();
            let id = job_id.to_owned();
            let emitter = self.event_emitter.clone();
            let live_settings = Arc::clone(&self.settings);
            let opts = TranscribeOptions {
                language: (!lang.is_empty()).then(|| lang.to_owned()),
                cancel: cancel.clone(),
                phrases,
            };
            let options = self.remote_options.clone();
            return run_future_sync(async move {
                let connection = RemoteConnection::connect(&pairing, &token, options)
                    .await.map_err(|err| err.to_string())?;
                let result = ow_remote::file_decode::transcribe_file(&connection, &path, &opts, |fraction| {
                    if !opts.cancel.is_canceled() && settings::show_transcription_progress(&live_settings) {
                        emitter.emit("upload:progress",json!({"jobId":id,"status":"transcribing","progress":10+(55.*fraction) as u8}));
                    }
                }).await;
                connection.close();
                result.map_err(|err|err.to_string())
            }).ok_or("Could not start remote file transcription.")?;
        }
        let mode = if self.speech_router.active_route()
            == crate::speech_router::ActiveSpeechRoute::Cloud
        {
            DecodeMode::CloudUpload
        } else {
            DecodeMode::SpeechWindows
        };
        let total = crate::adapters::probe_upload_file(path)
            .ok()
            .map(|info| info.duration_sec);
        let mut parts = Vec::new();
        let duration_s = decode_media(
            path,
            crate::adapters::media_decoder().as_deref(),
            mode,
            || cancel.is_canceled(),
            |window| {
                cancel.check().map_err(|e| e.to_string())?;
                let offset = window.start_secs;
                let length = window.samples.len() as f64 / f64::from(ow_engine::TARGET_SAMPLE_RATE);
                let id = job_id.to_owned();
                let emitter = self.event_emitter.clone();
                let live_settings = Arc::clone(&self.settings);
                let progress_cancel = cancel.clone();
                let job = SpeechJob {
                    lane: SpeechLane::FileUpload,
                    pcm_16k: window.samples,
                    options: TranscribeOptions {
                        cancel: cancel.clone(),
                        language: (!lang.is_empty()).then(|| lang.to_owned()),
                        phrases: phrases.clone(),
                    },
                    coalesce_key: None,
                    progress_cb: Some(std::sync::Arc::new(move |update| {
                        if progress_cancel.is_canceled() {
                            return;
                        }
                        let show = settings::show_transcription_progress(&live_settings);
                        if let Some(payload) =
                            upload_progress(&id, &update, show, offset, length, total)
                        {
                            emitter.emit("upload:progress", payload);
                        }
                    })),
                };
                let part = self
                    .speech_scheduler
                    .submit(job)
                    .wait()
                    .map_err(|e| e.to_string())?;
                if !part.text.trim().is_empty() {
                    parts.push(part.text.trim().to_owned());
                }
                Ok(())
            },
        )?;
        cancel.check().map_err(|e| e.to_string())?;
        Ok((parts.join(" "), duration_s))
    }

    pub(crate) fn finish_upload(
        &self,
        job: &mut crate::controller::UiUploadJob,
        path: Option<&str>,
        transcript: &ow_engine::batch::UploadTranscript,
        profile: Option<&ow_ai::text::profiles::CleanupProfile>,
        force_cleanup: bool,
        cancel: &ow_engine::CancellationToken,
    ) -> Result<(String, Option<String>), String> {
        cancel.check().map_err(|e| e.to_string())?;
        if transcript.raw_text.is_empty() {
            return Ok((String::new(), None));
        }
        let settings = self.core_settings_snapshot();
        let language = settings.speech.local_asr_language.trim();
        let started = std::time::Instant::now();
        let prepared = self
            .prepare_personalized_text(&transcript.raw_text, None)
            .map_err(|err| err.to_string())?;
        let do_cleanup = (force_cleanup || settings.ai.transcript_cleanup_enabled)
            && !cleanup_is_an_agent(&settings);
        let cleaned = if do_cleanup {
            self.try_ai_transcript_cleanup(
                &prepared,
                settings.ai.transcript_cleanup_level,
                None,
                profile,
                crate::controller::CleanupJob::Upload {
                    cancel,
                    context: transcript.batch_context.as_deref(),
                },
            )
        } else {
            None
        };
        let (cleaned, cleanup) = cleaned.unzip();
        let by_ai = cleaned.is_some();
        let final_text = cleaned.unwrap_or_else(|| prepared.local()).plain;
        let was_cleaned = by_ai || final_text != transcript.raw_text;
        let cleanup_time_s = started.elapsed().as_secs_f64();
        cancel.check().map_err(|e| e.to_string())?;
        let saved_id = match self.history_repo.insert(NewHistoryEntry {
            id: Some(job.id.clone()),
            created_at: Some(Utc::now()),
            raw_text: transcript.raw_text.clone(),
            cleaned_text: was_cleaned.then(|| final_text.clone()),
            show_original: false,
            title: Some(transcript.title.clone()),
            source: Some("upload".to_owned()),
            duration_ms: Some((transcript.duration_s * 1000.0).round() as i64),
            word_count: None,
            engine: Some(self.speech_scheduler.runtime_info().backend_id),
            model: Some(job.model_id.clone()),
            language: (!language.is_empty()).then(|| language.to_owned()),
            app_name: None,
            window_title: None,
            audio_path: if transcript.combined {
                None
            } else {
                path.map(str::to_owned)
            },
            tags: Vec::new(),
            starred: false,
            archived: false,
            metadata_json: Some(
                ow_db::history::TranscriptionDetails {
                    seconds: transcript.transcription_time_s,
                    file_size: Some(transcript.file_size),
                    cleanup,
                }
                .into_metadata(json!({"cleanup_time_s": cleanup_time_s})),
            ),
        }) {
            Ok(saved) => {
                let _ = self
                    .stats_repo
                    .record(StatRecordInput::from_history_entry(&saved));
                Some(saved.id)
            }
            Err(err) => {
                warn!("Failed to persist uploaded file transcription to history: {err}");
                None
            }
        };

        job.cleanup_applied = by_ai;
        Ok((final_text, saved_id))
    }

    /// Whether `AppController` is currently shutting down (used by Phase 8 helpers).
    #[allow(dead_code)]
    pub(crate) fn shutdown_flag_set(&self) -> bool {
        self.root_cancel_flag.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_engine::backend::SplitProgress;

    #[test]
    fn split_notices_survive_hidden_and_missing_positions() {
        let report = |chunks: Option<usize>, fraction| ProgressUpdate {
            message: String::new(),
            fraction,
            transcribing: chunks.is_some(),
            split: Some(SplitProgress {
                size_mb: 48.5,
                chunks,
            }),
        };
        for show in [false, true] {
            for fraction in [None, Some(0.)] {
                for chunks in [None, Some(3)] {
                    let update = report(chunks, fraction);
                    let event = upload_progress("take", &update, show, 0., 10., None).unwrap();
                    assert_eq!(event["splitSizeMb"], 48.5);
                    assert_eq!(event["splitChunks"], json!(chunks));
                }
            }
            let update = report(Some(3), Some(0.5));
            let event = upload_progress("take", &update, show, 0., 10., Some(10.));
            assert_eq!(event.is_some(), show);
        }
    }
}
