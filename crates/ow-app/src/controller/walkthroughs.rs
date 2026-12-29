//! Recording walkthroughs and finishing their guides.

use super::*;

/// Saved guides, the one being recorded, and work on publishing them.
pub(crate) struct Walkthroughs {
    pub(crate) library: Mutex<Vec<StoredWalkthrough>>,
    pub(crate) publish: Mutex<()>,
    pub(super) paste: Arc<ow_platform::walkthrough_paste::WalkthroughPaste>,
    pub(super) ready: Arc<Mutex<Option<WalkthroughReady>>>,
    pub(super) writer: super::walkthrough_writing::Writer,
}

/// Give walkthroughs from before there were references their numbers, oldest first.
pub(super) fn number_walkthroughs(db: &Database, items: &mut [StoredWalkthrough]) {
    let refs = RefRepository::new(db.clone());
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| {
        items[*a]
            .detail
            .created_at
            .cmp(&items[*b].detail.created_at)
    });
    for i in order {
        let detail = &mut items[i].detail;
        if let Err(err) = refs.assign_walkthrough(&detail.id) {
            warn!("Could not number a walkthrough: {err}");
        }
        detail.reference = refs.get(RecordKind::Walkthrough, &detail.id).ok().flatten();
    }
}

fn walkthrough_detail_to_summary(d: &UiWalkthroughDetail) -> UiWalkthroughSummary {
    UiWalkthroughSummary {
        id: d.id.clone(),
        reference: d.reference.clone(),
        title: d.title.clone(),
        created_at: d.created_at.clone(),
        shot_count: d.shot_count,
        duration_sec: d.duration_sec,
        status: d.status.clone(),
        export_format: d.export_format.clone(),
        written_up: d.writeup_versions.len() > 1,
    }
}

impl AppController {
    #[must_use]
    pub fn list_walkthroughs(&self) -> Vec<UiWalkthroughSummary> {
        let list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.iter()
            .map(|w| walkthrough_detail_to_summary(&w.detail))
            .collect()
    }

    #[must_use]
    pub fn get_walkthrough_detail(&self, id: &str) -> Option<UiWalkthroughDetail> {
        let list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.iter()
            .find(|w| w.detail.id == id)
            .map(|w| w.detail.clone())
    }

    pub fn walkthrough_writeup_screenshots(
        &self,
        id: &str,
        version: u32,
    ) -> ControllerResult<Vec<ow_walkthrough::desktop::WriteupScreenshot>> {
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.writeup_previews(
            &self.save_folders().captures,
            version,
            crate::adapters::encode_base64,
        )?)
    }

    pub fn copy_walkthrough_screenshot(
        &self,
        id: &str,
        version: u32,
        shot_id: &str,
    ) -> ControllerResult<()> {
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let path = detail.saved_screenshot(&self.save_folders().captures, version, shot_id)?;
        let png = ow_walkthrough::desktop::read_screenshot_png(&path)?;
        self.clipboard.write_image_file(&path, &png)?;
        Ok(())
    }

    pub fn start_walkthrough(&self, title: String) -> ControllerResult<UiWalkthroughDetail> {
        self.start_walkthrough_inner(title, None, None, None)
    }

    /// Shared by the tray and global shortcut, including while the main webview is asleep.
    pub fn toggle_walkthrough(self: &Arc<Self>) -> ControllerResult<()> {
        if let Some(active) = self
            .list_walkthroughs()
            .into_iter()
            .find(|w| matches!(w.status.as_str(), "capturing" | "paused"))
        {
            if !self.event_emitter.finish_open_snap(&active.id) {
                self.stop_interactive_walkthrough(&active.id)?;
            }
        } else {
            let prefs = self.core_settings_snapshot().walkthroughs;
            self.start_interactive_walkthrough(
                prefs.walkthrough_title,
                prefs.walkthrough_auto_mode,
                prefs.walkthrough_write_up.then(|| "Walkthrough".to_owned()),
            )?;
        }
        Ok(())
    }

    /// Only the interactive Start action may opt into automatic screen capture.
    pub fn start_interactive_walkthrough(
        self: &Arc<Self>,
        title: String,
        auto_mode: bool,
        writeup_style: Option<String>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let detail = self.start_walkthrough_inner(
            title,
            auto_mode.then(|| Arc::downgrade(self)),
            writeup_style,
            None,
        )?;
        self.show_walkthrough_panel(&detail);
        Ok(detail)
    }

    fn show_walkthrough_panel(&self, detail: &UiWalkthroughDetail) {
        self.emit_ui_event(
            "walkthrough:panel",
            json!({
                "walkthroughId":detail.id,
                "autoMode":detail.auto_mode,
                "minimize": self.core_settings_snapshot().walkthroughs.walkthrough_minimize_to_tray
            }),
        );
    }

    fn start_walkthrough_inner(
        &self,
        title: String,
        auto: Option<std::sync::Weak<Self>>,
        writeup_style: Option<String>,
        resume: Option<&str>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "OpenWhisper is shutting down.".to_owned(),
            ));
        }
        if self.backup_gate.is_backup_active() {
            return Err(ControllerError::Busy(
                "Cannot start a walkthrough while a backup or restore is running.".to_owned(),
            ));
        }
        if self.get_dictation_state() != DictationState::Idle {
            return Err(ControllerError::Busy(
                "Finish the active dictation before starting a walkthrough.".to_owned(),
            ));
        }
        if self.meetings.engine.is_active() {
            return Err(ControllerError::Busy(
                "End the active meeting before starting a walkthrough.".to_owned(),
            ));
        }

        let clean_title = if title.trim().is_empty() {
            self.core_settings_snapshot().walkthroughs.walkthrough_title
        } else {
            title.trim().to_owned()
        };

        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish the active recording before starting a walkthrough.".into(),
            ));
        }
        let _ = self.stop_mic_test();
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.walkthrough_writing().is_some() {
            return Err(ControllerError::Busy(
                "Wait for the last walkthrough's write-up, or cancel it".into(),
            ));
        }
        let previous = resume
            .map(|id| self.prepare_walkthrough_audio(id, None))
            .transpose()?;
        let folder = if let Some(detail) = &previous {
            self.walkthrough_folder(&detail.id)
        } else {
            ow_walkthrough::storage::new_capture_folder(
                &self.save_folders().captures,
                chrono::Local::now(),
            )?
        };
        let id = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // Auto Mode is optional. A failed observer must not discard a new
        // recording or prevent resuming a recoverable draft.
        let observer = auto.map(|weak| {
            let target = id.clone();
            let delay = self
                .core_settings_snapshot()
                .walkthroughs
                .walkthrough_capture_delay;
            let active = weak.clone();
            let guide = target.clone();
            let (timer, clicks) = ow_walkthrough::session::AutoCapture::start_routed(
                delay,
                move |point| {
                    active
                        .upgrade()
                        .is_some_and(|c| c.event_emitter.walkthrough_click(&guide, point))
                },
                move |point| {
                    let Some(ctrl) = weak.upgrade().filter(|c| !c.is_shutting_down()) else {
                        return;
                    };
                    let Some(bounds) = ctrl
                        .screen_capture
                        .list_monitors()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|m| m.bounds)
                        .find(|r| r.contains_point(point.x, point.y))
                    else {
                        return;
                    };
                    let region = CaptureRegionInput {
                        x: bounds.x,
                        y: bounds.y,
                        width: bounds.width,
                        height: bounds.height,
                    };
                    if let Err(err) = ctrl.capture_live_shot(&target, Some(region))
                        && !matches!(err, ControllerError::Busy(_) | ControllerError::NotFound(_))
                    {
                        ctrl.emit_ui_event("toast", json!({"message": format!("Automatic screenshot failed: {err}"), "tone": "error"}));
                    }
                },
            ).map_err(|error| {
                warn!("Could not start walkthrough capture timer: {error}");
                "Auto Mode couldn't start. Recording continues in manual mode."
            })?;
            let clicks: Arc<ow_platform::hotkeys::WalkthroughClick> = Arc::new(clicks);
            let monitor = self
                .hotkey_backend
                .observe_walkthrough_clicks(Arc::downgrade(&clicks))?;
            if !self.screen_capture.list_monitors().is_ok_and(|monitors| {
                monitors.iter().any(|m| !m.bounds.is_empty())
            }) {
                return Err("Auto Mode couldn't find a screen to capture. Narration is still recording.");
            }
            Ok(WalkthroughObserver {
                _monitor: monitor,
                timer,
                _clicks: clicks,
            })
        });
        let (observer, warning) = match observer.transpose() {
            Ok(observer) => (observer, None),
            Err(message) => (None, Some(message)),
        };
        let auto_mode = observer.is_some();
        let (mut session, prefix) = if previous.is_some() {
            let session = ow_walkthrough::session::recover_session(&folder, true)?;
            let wav = ow_walkthrough::storage::local_file(&folder, &session.audio_name)?;
            let prefix = ow_audio::wav::read_wav_as_16k_mono_i16(&wav)?;
            (session, prefix)
        } else {
            let mut session =
                WalkthroughSession::with_folder(folder.clone(), Utc::now().fixed_offset());
            session.start()?;
            std::fs::create_dir_all(&folder)?;
            (session, Vec::new())
        };
        let mut config = RecorderConfig::new(folder.join(ow_walkthrough::storage::AUDIO_NAME));
        config.device_priority = self.input_priority();
        // Share the throttled meter only. A walkthrough never feeds the
        // dictation preview or its speech worker.
        let mut recorder = AudioRecorder::new(Arc::clone(&self.audio_backend), config)
            .with_callbacks(RecorderCallbacks {
                on_level: self.dictation.recorder_callbacks.on_level.clone(),
                on_pcm_16k: None,
                on_vad_event: None,
                on_error: None,
            });

        let detail = if let Some(mut detail) = previous {
            detail.restore_session(&folder, &session);
            detail.status = "capturing".into();
            detail.draft_audio_ready = None;
            detail.notes_enabled = writeup_style.is_some();
            detail.auto_mode = auto_mode;
            detail.duration_sec = (prefix.len() as u64).div_ceil(16_000);
            detail
        } else {
            let export_format = {
                let s = self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                walkthrough_format_to_ui(s.walkthroughs.walkthrough_copy_format).to_owned()
            };

            let created_at = Utc::now().to_rfc3339();
            let writeup_markdown = format!("# {clean_title}\n");
            let refs = RefRepository::new(self.database.clone());
            if let Err(err) = refs.assign_walkthrough(&id) {
                warn!("Could not number the walkthrough: {err}");
            }
            UiWalkthroughDetail {
                id: id.clone(),
                reference: self.reference(RecordKind::Walkthrough, &id),
                title: clean_title.clone(),
                created_at: created_at.clone(),
                shot_count: 0,
                duration_sec: 0,
                status: "capturing".to_owned(),
                export_format,
                writeup_markdown: writeup_markdown.clone(),
                writeup_versions: vec![UiWalkthroughWriteupVersion {
                    version: 1,
                    style: "As-spoken".to_owned(),
                    created_at,
                    markdown: writeup_markdown,
                }],
                active_writeup_version: Some(1),
                copied: None,
                draft_audio_ready: None,
                trailing_narration: String::new(),
                trailing_agent_notes: Vec::new(),
                notes_enabled: writeup_style.is_some(),
                auto_mode,
                shots: Vec::new(),
            }
        };

        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;
        recorder.start_with_prefix(prefix)?;
        let journal = recorder
            .journal_id()
            .ok_or_else(|| ControllerError::Busy("No recording journal".into()))?;
        if let Err(err) = session.checkpoint_recording(journal) {
            let _ = recorder.cancel();
            return Err(err.into());
        }
        list.retain(|w| w.detail.id != id);
        list.insert(
            0,
            StoredWalkthrough {
                latest_thumbnail: None,
                observer,
                writeup_style,
                detail: detail.clone(),
                session: Some(session),
                recorder: Some(recorder),
                recording_guard: Some(guard),
            },
        );
        self.persist_walkthrough_detail(&detail);
        drop(list);
        if let Some(message) = warning {
            self.emit_ui_event("toast", json!({"message":message, "tone":"warning"}));
        }
        self.publish_event(
            AppEvent::WalkthroughStarted {
                job_id: JobId::from(detail.id.clone()),
                source: JobSource::Ui,
                auto_mode,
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

    // The publish lock serializes recovery with delete, resume and finish.
    fn prepare_walkthrough_audio(
        &self,
        id: &str,
        source: Option<&Path>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        use ow_walkthrough::{session, storage};
        let current = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        let folder = self.walkthrough_folder(&current.id);
        current.ensure_draft(&folder)?;
        if let Some(source) = source {
            session::attach_draft_audio(&folder, source)?;
        } else if !session::draft_has_audio(&folder) {
            let draft = session::read_draft(&folder)?;
            let recordings = self.save_folders().recordings;
            let wav = folder.join(storage::AUDIO_NAME);
            // Rust journals are private to this capture. Python journals may
            // already have been exported into the global recordings folder.
            if !draft.journal_id.is_empty() {
                recover_recordings(&wav, &recordings, Some(&draft.journal_id))?;
                recover_recordings(
                    &self.paths.recorded_audio_file(),
                    &recordings,
                    Some(&draft.journal_id),
                )?;
            }
            let _ = std::fs::remove_dir(ow_audio::journal::recovery_directory(&wav));
            session::find_draft_audio(&folder, &recordings)?;
        }
        let mut detail = UiWalkthroughDetail::load(&folder)?;
        detail.reference.clone_from(&current.reference);
        if detail != current {
            self.replace_guide(&detail);
        }
        Ok(detail)
    }

    fn replace_guide(&self, detail: &UiWalkthroughDetail) {
        if let Some(entry) = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .find(|w| w.detail.id == detail.id)
        {
            entry.latest_thumbnail = None;
            entry.detail.clone_from(detail);
        }
        self.emit_ui_event(
            "walkthrough:updated",
            json!({
                "walkthroughId": detail.id, "shotCount": detail.shot_count, "status": detail.status,
            }),
        );
    }

    /// Link recovered recordings without invoking speech, AI, or the clipboard.
    pub fn recover_walkthrough_audio(&self) {
        for item in self
            .list_walkthroughs()
            .into_iter()
            .filter(|w| w.status == "interrupted")
        {
            if self.is_shutting_down() {
                break;
            }
            let _publish = self
                .walkthroughs
                .publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let folder = self.walkthrough_folder(&item.id);
            if folder.join(ow_walkthrough::storage::DRAFT_NAME).is_file()
                && let Err(err) = self.prepare_walkthrough_audio(&item.id, None)
            {
                tracing::debug!("Walkthrough audio unavailable: {err}");
            }
        }
    }

    pub fn attach_walkthrough_audio(
        &self,
        id: &str,
        source: &Path,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.prepare_walkthrough_audio(id, Some(source))
    }

    pub fn resume_walkthrough(
        self: &Arc<Self>,
        id: &str,
        auto: bool,
        style: Option<String>,
    ) -> ControllerResult<UiWalkthroughDetail> {
        let detail = self.start_walkthrough_inner(
            String::new(),
            auto.then(|| Arc::downgrade(self)),
            style,
            Some(id),
        )?;
        self.show_walkthrough_panel(&detail);
        Ok(detail)
    }

    pub fn recover_walkthrough(&self, id: &str) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.finish_guide(id, false, true)
    }

    pub fn stop_walkthrough(&self, id: &str) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.finish_guide(id, false, false)
    }

    pub fn stop_interactive_walkthrough(
        &self,
        id: &str,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.event_emitter.finish_drawing(id);
        self.finish_guide(id, true, false)
    }

    fn finish_guide(
        &self,
        id: &str,
        interactive: bool,
        recovering: bool,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let publishing = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = self.walkthrough_folder(id);
        let (mut detail, mut session, recorder, _guard, writeup_style) = if recovering {
            if self.is_shutting_down() || self.capture_active() {
                return Err(ControllerError::Busy(
                    "Finish the active recording before recovering a walkthrough.".into(),
                ));
            }
            let guard = self
                .backup_gate
                .try_acquire_activity(GateActivity::Dictation)?;
            let mut detail = self.prepare_walkthrough_audio(id, None)?;
            let session = ow_walkthrough::session::recover_session(&folder, false)?;
            detail.restore_session(&folder, &session);
            (detail, session, None, Some(guard), None)
        } else {
            let mut list = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
                return Ok(None);
            };
            let Some(recorder) = entry.recorder.take() else {
                return Ok(Some(entry.detail.clone()));
            };
            entry.observer = None;
            entry.detail.auto_mode = false;
            let session = entry
                .session
                .take()
                .ok_or_else(|| ControllerError::Busy("No capture session".into()))?;
            (
                entry.detail.clone(),
                session,
                Some(recorder),
                entry.recording_guard.take(),
                entry.writeup_style.take(),
            )
        };
        session.end();
        detail.notes_enabled = false;
        let prefs = self.core_settings_snapshot().walkthroughs;
        let saved = (|| -> ControllerResult<()> {
            let wav = folder.join(&session.audio_name);
            let samples = if let Some(mut recorder) = recorder {
                let audio = recorder.stop_and_finalize(Some(&wav))?;
                recorder.acknowledge_recording()?;
                let _ = std::fs::remove_dir(ow_audio::journal::recovery_directory(
                    &folder.join(ow_walkthrough::storage::AUDIO_NAME),
                ));
                detail.duration_sec = audio.duration_secs.ceil() as u64;
                audio.samples_16k
            } else {
                ow_audio::wav::read_wav_as_16k_mono_i16(&wav)?
            };
            // Narration always stays with the local speech backend.
            let backend = self.speech_router.local_backend();
            let options = TranscribeOptions {
                language: Some(self.get_settings().language),
                ..Default::default()
            };
            let board = session.storyboard();
            let marks = &board.cuts_s;
            let aligned = if !board.notes_s.is_empty() || marks.len() > 1 {
                ow_walkthrough::sections::decode_with_notes(
                    &samples,
                    16_000,
                    marks,
                    &board.notes_s,
                    |clip| {
                        if audible(clip) {
                            backend.transcribe(clip, &options, None).map(|t| t.text)
                        } else {
                            Ok(String::new())
                        }
                    },
                )?
            } else {
                let samples: Vec<_> = samples
                    .into_iter()
                    .map(|s| f32::from(s) / 32768.0)
                    .collect();
                let transcript = if audible(&samples) {
                    backend.transcribe(&samples, &options, None)?
                } else {
                    Default::default()
                };
                use ow_walkthrough::sections::TranscriptSegment;
                let segment = |text, start_s, end_s| TranscriptSegment {
                    text,
                    start_s,
                    end_s,
                    words: Vec::new(),
                };
                let segments: Vec<_> = if transcript.words.is_empty() {
                    transcript
                        .segments
                        .into_iter()
                        .map(|s| segment(s.text, s.start_s, s.end_s))
                        .collect()
                } else {
                    transcript
                        .words
                        .into_iter()
                        .map(|w| segment(w.text, w.start_s, w.end_s))
                        .collect()
                };
                if segments.is_empty() {
                    ow_walkthrough::sections::AlignedTranscript {
                        section_texts: vec![transcript.text],
                        notes: Vec::new(),
                    }
                } else {
                    ow_walkthrough::sections::split_transcript_by_marks(&segments, marks, &[])
                }
            };
            detail.apply_narration(board.arrange(aligned), |text| {
                self.prepare_personalized_text(
                    &text,
                    interactive.then_some(LiveSnippets {
                        focus: None,
                        personal_dictation: false,
                    }),
                )
                .map(|t| t.local().plain)
                .unwrap_or(text)
            });
            let spoken = detail.publish(&folder, &prefs)?;
            detail.refresh_spoken(&spoken)?;
            detail.status = "ready".into();
            detail.draft_audio_ready = None;
            detail.save_metadata(&folder)?;
            session.complete_draft(&folder)?;
            Ok(())
        })();
        if let Err(err) = saved {
            // Preserve the checkpoint on any failure, including local model
            // failures. A failed attempt must never report a successful copy.
            detail.status = "interrupted".into();
            detail.draft_audio_ready = Some(ow_walkthrough::session::draft_has_audio(&folder));
            self.replace_guide(&detail);
            return Err(ControllerError::InvalidInput(format!(
                "Walkthrough saved as a draft. {err}"
            )));
        }
        // The panel needs to distinguish the saved spoken draft from final delivery.
        // Keep the write-up registered through copying, including the spoken fallback.
        let writing = writeup_style
            .filter(|_| {
                self.core_settings_snapshot()
                    .walkthroughs
                    .walkthrough_write_up
                    && !self.is_shutting_down()
            })
            .map(|style| {
                (
                    style,
                    self.begin_writeup(id, uuid::Uuid::new_v4().to_string(), true),
                )
            });
        self.replace_guide(&detail);
        drop(publishing);
        let mut written_up = false;
        let mut write_up_error = None;
        if let Some((style, job)) = &writing {
            let outcome = match job {
                Ok(job) => job.run(id, style.clone(), None),
                Err(err) => Err(ControllerError::Busy(err.to_string())),
            };
            if self.is_shutting_down() {
                return Ok(Some(detail));
            }
            match outcome {
                Ok(Some(updated)) => {
                    detail = updated;
                    written_up = true;
                }
                Ok(None) => return Ok(None),
                Err(err) => {
                    // Cancellation leaves all earlier versions alone. Deliver
                    // the spoken document even if another version was selected.
                    detail.active_writeup_version = Some(1);
                    let reason = err.to_string();
                    let notice = if reason == "canceled" {
                        json!({"message":"AI write-up canceled. Saved the as-spoken walkthrough.", "tone":"info"})
                    } else {
                        json!({"message":format!("Walkthrough saved. Write-up failed: {reason}"), "tone":"warning"})
                    };
                    write_up_error = Some(reason);
                    self.emit_ui_event("toast", notice);
                }
            }
        }
        let mut delivery = None;
        if interactive && !self.is_shutting_down() {
            let mut paste_status = None;
            let settings = self.core_settings_snapshot();
            let format = settings.walkthroughs.walkthrough_copy_format;
            detail.export_format = walkthrough_format_to_ui(format).to_owned();
            if format == WalkthroughCopyFormat::AgentTask && settings.paste.auto_paste {
                // Capture the destination before notifying the desktop that the guide is ready.
                if let Some(target) = self.walkthroughs.paste.begin() {
                    match self.walkthrough_for_copy(id, detail.active_writeup_version) {
                        Ok(result) => {
                            // Keep manual instructions available if the target rejects the attachment.
                            let (_, prompt) = result.clipboard(format);
                            detail.copied = Some(self.clipboard.write_text(&prompt).is_ok());
                            delivery = Some((target, result.pdf, prompt));
                        }
                        Err(err) => {
                            detail.copied = Some(false);
                            paste_status =
                                Some(format!("Couldn't open the saved walkthrough. {err}"));
                        }
                    }
                } else {
                    paste_status = Some("Walkthrough saved. Another paste is in progress.".into());
                }
            } else {
                detail.copied = Some(
                    match self.copy_walkthrough(id, format, detail.active_writeup_version) {
                        Ok(()) => true,
                        Err(err) => {
                            self.emit_ui_event("toast", json!({"message":format!("Walkthrough saved. Copy failed: {err}"), "tone":"warning"}));
                            false
                        }
                    },
                );
            }
            if let Some(message) = &paste_status {
                self.walkthrough_paste_warning(message.clone());
            }
            // The earlier ready update describes the saved transcript. Only now do
            // we know the delivered version, copy outcome and paste destination.
            self.present_walkthrough_ready(
                &detail,
                written_up,
                write_up_error,
                delivery.is_some(),
                paste_status,
            );
        }
        let (number, reference) = self.walkthrough_number(id);
        self.publish_event(
            AppEvent::WalkthroughFinished {
                folder: id.to_owned(),
                number,
                reference,
                shots: u32::try_from(detail.shot_count).unwrap_or(u32::MAX),
                duration_s: detail.duration_sec as f64,
                written_up,
            },
            None,
        );
        if let Some((target, file, prompt)) = delivery {
            self.send_walkthrough(target, file, prompt);
        }
        Ok(Some(detail))
    }

    pub fn copy_walkthrough(
        &self,
        id: &str,
        format: WalkthroughCopyFormat,
        version: Option<u32>,
    ) -> ControllerResult<()> {
        let result = self.walkthrough_for_copy(id, version)?;
        let (files, text) = result.clipboard(format);
        if files.is_empty() {
            self.clipboard.write_text(&text)?;
        } else {
            self.clipboard.write_files(&files, &text)?;
        }
        Ok(())
    }

    pub fn walkthrough_document_path(
        &self,
        id: &str,
        version: u32,
        action: WalkthroughDocumentAction,
    ) -> ControllerResult<PathBuf> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.saved_document(&self.save_folders().captures, version, action)?)
    }

    pub(super) fn walkthrough_for_copy(
        &self,
        id: &str,
        version: Option<u32>,
    ) -> ControllerResult<ow_walkthrough::session::WalkthroughResult> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let detail = self
            .get_walkthrough_detail(id)
            .ok_or_else(|| ControllerError::NotFound("Walkthrough not found".into()))?;
        Ok(detail.result(
            &self.walkthrough_folder(id),
            version,
            &self.core_settings_snapshot().walkthroughs,
        )?)
    }

    pub fn update_walkthrough(
        &self,
        id: &str,
        patch: Value,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let _publish = self
            .walkthroughs
            .publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut detail) = self.get_walkthrough_detail(id) else {
            return Ok(None);
        };
        detail.require_editable()?;
        let previous = detail.clone();
        let folder = self.walkthrough_folder(id);
        if patch.get("expectedMarkdown").is_some() {
            detail.edit_writeup(&folder, &patch, &self.core_settings_snapshot().walkthroughs)?;
        } else if detail.review(&patch)? && detail.status == "ready" {
            let spoken = detail.publish(&folder, &self.core_settings_snapshot().walkthroughs)?;
            detail.refresh_spoken(&spoken)?;
        }
        let mut list = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = list.iter_mut().find(|w| w.detail.id == id) else {
            return Ok(None);
        };
        if entry.session.is_some()
            && detail
                .shots
                .iter()
                .map(|s| &s.id)
                .ne(previous.shots.iter().map(|s| &s.id))
        {
            return Err(ControllerError::Busy("Use the live walkthrough controls to rearrange or remove screenshots while recording.".into()));
        }
        if entry.detail != previous {
            return Err(ControllerError::Busy(
                "The document changed; reopen Review".into(),
            ));
        }
        detail.save_metadata(&folder)?;
        entry.detail.clone_from(&detail);
        drop(list);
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

    pub fn export_walkthrough(
        &self,
        id: &str,
        format: &str,
        output_path: Option<String>,
    ) -> ControllerResult<WalkthroughExportOutcome> {
        self.export_walkthrough_aligned(id, format, output_path, None)
    }
}
