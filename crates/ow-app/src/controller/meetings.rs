//! Starting, stopping and showing meetings.

use super::*;

/// The meeting engine, its audio and consent, and the state of the running meeting.
pub(crate) struct Meetings {
    pub(crate) repo: Arc<MeetingsRepository>,
    pub(crate) setup: Mutex<Option<crate::meeting_setup::SetupSession>>,
    pub(crate) speech: crate::meeting_runtime::MeetingSpeechState,
    pub(crate) engine: Arc<MeetingEngine>,
    pub(crate) audio_port: Arc<dyn MeetingAudioPort>,
    pub(crate) cpal_port: Option<Arc<CpalMeetingAudioPort>>,
    pub(crate) consent: Arc<dyn MeetingConsentGate>,
    pub(crate) refinalize: Arc<RefinalizeCoordinator>,
    pub(crate) insights: Mutex<HashMap<String, bool>>,
    pub(super) engine_lease: Mutex<Option<EngineLease>>,
    pub(super) level_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// What the After a meeting and Fast judgments pages ask of a new meeting.
fn meeting_options_from_settings(
    m: &ow_core::settings::MeetingSettings,
    client_only: bool,
) -> MeetingStartOptions {
    use ow_meeting::agent::charter::ReportView;
    let mut report_views: Vec<ReportView> = [
        (m.meeting_report_ribbon, ReportView::Ribbon),
        (m.meeting_report_brief, ReportView::Brief),
        (m.meeting_report_signal, ReportView::Signal),
    ]
    .into_iter()
    .filter_map(|(on, view)| on.then_some(view))
    .collect();
    if report_views.is_empty() {
        report_views.push(ReportView::Ribbon);
    }
    let fast = m.typesafe_enabled;
    MeetingStartOptions {
        asr_language: Some(m.meeting_language.clone()),
        // A host grant covers live speech only. Saved audio stays here.
        redecode_at_end: m.meeting_end_redecode && !client_only,
        redecode_coverage_guard: m.meeting_redecode_coverage_guard,
        polish_at_end: m.meeting_end_polish,
        report_at_end: m.meeting_end_report,
        citations_enabled: fast && m.typesafe_citations_enabled,
        topic_shift_enabled: fast && m.typesafe_topic_shift_enabled,
        highlights_enabled: fast && m.typesafe_highlights_enabled,
        questions_enabled: fast && m.typesafe_question_radar_enabled,
        speakers_enabled: match m.meeting_speaker_id_backend {
            ow_core::settings::MeetingSpeakerIdBackend::Off => false,
            ow_core::settings::MeetingSpeakerIdBackend::RemoteHost => true,
            _ => !client_only,
        },
        voice_commands_enabled: fast && m.typesafe_voice_commands_enabled,
        voice_wake_names: m.typesafe_voice_command_names.clone(),
        insight_review_enabled: m.review_enabled(),
        insight_review_sensitivity: m.meeting_insight_review_sensitivity,
        report_views,
        ..MeetingStartOptions::default()
    }
}

impl AppController {
    pub fn list_meetings(&self) -> ControllerResult<Vec<UiMeetingSummary>> {
        self.meeting_cards(false, 100)
    }

    pub fn meeting_cards(
        &self,
        local_only: bool,
        limit: usize,
    ) -> ControllerResult<Vec<UiMeetingSummary>> {
        self.meeting_cards_page(local_only, limit, 0)
    }

    pub fn meeting_cards_page(
        &self,
        local_only: bool,
        limit: usize,
        offset: usize,
    ) -> ControllerResult<Vec<UiMeetingSummary>> {
        self.meeting_search_page(local_only, limit, offset, "")
    }

    pub(super) fn meeting_search_page(
        &self,
        local_only: bool,
        limit: usize,
        offset: usize,
        search: &str,
    ) -> ControllerResult<Vec<UiMeetingSummary>> {
        let origin = if local_only {
            OriginFilter::LocalOnly
        } else {
            OriginFilter::All
        };
        Ok(self
            .meetings
            .repo
            .desktop_overviews_search(limit, offset, origin, search)?
            .into_iter()
            .map(|card| {
                let mut summary = self.meeting_summary(
                    &card.meeting,
                    card.speakers,
                    card.words,
                    card.has_insights,
                    false,
                );
                let folder = summary.origin_device_id.is_none()
                    && ow_meeting::playback::local_recording_folder(&card.meeting).is_some();
                summary.has_recording_folder = Some(folder);
                summary.has_audio = Some(
                    summary.audio_path.is_some()
                        || (folder && self.meeting_recording(&card.meeting).is_some()),
                );
                summary.preview_text = (!card.preview_text.is_empty()).then_some(card.preview_text);
                summary.content_match = card.content_match;
                summary
            })
            .collect())
    }

    pub fn meeting_sidebar_cards(
        &self,
        local_only: bool,
        limit: usize,
        offset: usize,
    ) -> ControllerResult<Vec<AnnotatedCard<UiMeetingSummary>>> {
        self.meeting_sidebar_search(local_only, limit, offset, "")
    }

    pub fn meeting_sidebar_search(
        &self,
        local_only: bool,
        limit: usize,
        offset: usize,
        search: &str,
    ) -> ControllerResult<Vec<AnnotatedCard<UiMeetingSummary>>> {
        let rows = self.meeting_search_page(local_only, limit, offset, search)?;
        let ids: Vec<_> = rows
            .iter()
            .filter(|m| m.origin_device_id.is_none())
            .map(|m| m.id.as_str())
            .collect();
        let mut badges = self.history_repo.annotation_badges("meeting", Some(&ids))?;
        Ok(rows
            .into_iter()
            .map(|item| AnnotatedCard {
                agent_badge: badges.remove(&item.id),
                item,
            })
            .collect())
    }

    pub fn get_meeting_detail(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        let Some(meeting) = self.meetings.repo.get_by_origin(id, OriginFilter::All)? else {
            return Ok(None);
        };
        Ok(Some(self.build_meeting_detail(meeting)?))
    }

    /// Agent metadata stays separate from the meeting's report and user notes.
    pub fn annotate_meeting(
        &self,
        id: &str,
        edit: ow_db::history::RecordAnnotationEdit,
    ) -> ControllerResult<Option<RecordAnnotation>> {
        let meeting = self.meetings.repo.get(id)?.ok_or_else(|| {
            ControllerError::NotFound("Local meeting no longer available.".into())
        })?;
        let saved = self.history_repo.edit_annotation("meeting", id, edit)?;
        let status = self.meeting_summary(&meeting, 0, 0, false, false).status;
        self.event_emitter.emit(
            "meeting:updated",
            json!({ "meetingId": id, "status": status }),
        );
        Ok(saved)
    }

    pub async fn start_meeting(
        &self,
        title: String,
        with_insights: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_with_options(title, with_insights, true)
            .await
    }

    pub async fn start_meeting_with_options(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_session(title, with_insights, capture_system_audio, None)
            .await
    }

    /// The desktop can choose a note taker for one meeting without changing
    /// the saved provider used by shortcuts, call detection and other sessions.
    pub async fn start_meeting_session(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_capture(
            title,
            with_insights,
            capture_system_audio,
            external_notes,
            false,
        )
        .await
    }

    pub async fn start_meeting_capture(
        &self,
        title: String,
        with_insights: bool,
        capture_system_audio: bool,
        external_notes: Option<bool>,
        capture_only: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        self.start_meeting_with_input(
            title,
            with_insights,
            ow_audio::meeting::SystemAudioPolicy::optional(capture_system_audio),
            external_notes,
            capture_only,
            false,
        )
        .await
    }

    pub(crate) async fn start_meeting_with_input(
        &self,
        title: String,
        with_insights: bool,
        system_audio: ow_audio::meeting::SystemAudioPolicy,
        external_notes: Option<bool>,
        capture_only: bool,
        demo: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        let _starting = self
            .meetings
            .speech
            .starting
            .try_lock()
            .map_err(|_| ControllerError::Busy("A meeting is already starting.".into()))?;
        self.check_desktop_maintenance()?;
        if external_notes == Some(true) && with_insights {
            return Err(ControllerError::InvalidInput(
                "Choose either RustyWhisper or your own assistant for notes.".into(),
            ));
        }
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "RustyWhisper is shutting down.".to_owned(),
            ));
        }
        // Enforce dictation & backup busy gates (`A04-78` / `A04-98`).
        if self.capture_active() {
            return Err(ControllerError::Busy(
                "Finish the current recording or upload before starting a meeting.".into(),
            ));
        }
        if self.backup_gate.is_backup_active() {
            return Err(ControllerError::Busy(
                "Cannot start a meeting while a backup or restore is running.".to_owned(),
            ));
        }
        {
            let activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let snap = activity.snapshot();
            if snap.meeting_active {
                return Err(ControllerError::Busy(
                    "A meeting is already in progress.".to_owned(),
                ));
            }
            if snap.recording || snap.transcribing {
                return Err(ControllerError::Busy(
                    "Finish the active dictation before starting a meeting.".to_owned(),
                ));
            }
            if snap.backup_in_progress {
                return Err(ControllerError::Busy(
                    "Cannot start a meeting while a backup or restore is running.".to_owned(),
                ));
            }
        }

        // The engine is still idle during a cold load. Restore the tray on
        // failure or cancellation as well as after a successful start.
        struct Starting<'a>(&'a dyn EventEmitter);
        impl Drop for Starting<'_> {
            fn drop(&mut self) {
                self.0.tray_meeting_starting(false);
            }
        }
        let _tray = Starting(self.event_emitter.as_ref());
        self.event_emitter.tray_meeting_starting(true);
        // Loading the meeting's own model can take a while, so nothing else is held yet.
        if capture_only {
            let m = self.core_settings_snapshot().meetings;
            if with_insights
                || external_notes == Some(true)
                || (m.meeting_speech_separate
                    && m.meeting_asr_source == ow_core::settings::MeetingAsrSource::Remote)
            {
                return Err(ControllerError::InvalidInput(
                    "Recording without transcription requires local audio and no AI insights."
                        .into(),
                ));
            }
        } else if !demo {
            self.prepare_meeting_speech(
                system_audio != ow_audio::meeting::SystemAudioPolicy::Disabled,
            )
            .await?;
        }

        // Stop active mic test and audio playback before opening meeting capture (`A04-07`).
        if !demo {
            let _ = self.stop_mic_test();
            self.audio_player.stop();
        }

        // Acquire speech scheduler lease cleanly (`A03-13`).
        let claim_gates = ClaimGates {
            backup_in_progress: self.backup_gate.is_backup_active(),
            host_update_active: self.backup_gate.maintenance_active(),
            shutting_down: self.is_shutting_down(),
            recorder_busy: self.get_dictation_state() != DictationState::Idle,
        };
        let lease_id = format!("meeting-{}", Uuid::new_v4());
        let engine_lease = self
            .speech_scheduler
            .try_acquire_lease(SpeechLane::Meeting, lease_id, claim_gates)
            .map_err(|reason| {
                self.release_meeting_speech();
                ControllerError::Busy(reason.to_string())
            })?;
        if !demo && let Some(ref cpal_port) = self.meetings.cpal_port {
            cpal_port.set_input_priority(self.input_priority());
            cpal_port.set_system_audio_policy(system_audio);
        }

        let (destination, engine_name) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let info = self.meetings.speech.speech.runtime_info();
            let engine_name = info.model_label.unwrap_or(info.backend_id);
            (crate::meeting_runtime::notes_destination(&s), engine_name)
        };

        // Per `a04-meeting-insights-per-meeting`: every meeting that requests AI insights
        // builds a fresh ConsentDestination and asks `MeetingConsentGate` — never reuses a
        // stored grant across meetings.
        let insights_destination = with_insights.then_some(destination);

        let options = MeetingStartOptions {
            title: if title.trim().is_empty() {
                "Live Meeting Session".to_owned()
            } else {
                title.trim().to_owned()
            },
            spool_root: self.save_folders().meetings,
            request_ai_insights: with_insights,
            insights_destination,
            capture_only,
            engine_name: if capture_only {
                "Audio only".into()
            } else {
                engine_name
            },
            external_notes: external_notes.unwrap_or_else(|| {
                crate::meeting_runtime::notes_are_external(&self.core_settings_snapshot())
            }),
            ..meeting_options_from_settings(
                &self.core_settings_snapshot().meetings,
                self.client_only(),
            )
        };

        let started = if demo {
            self.meetings.engine.start_demo(options).await
        } else {
            self.meetings
                .engine
                .start_capturing(options, self.root_speech_cancel.token())
                .await
        };
        let outcome = match started {
            Ok(out) => out,
            Err(err) => {
                engine_lease.release();
                self.release_meeting_speech();
                return Err(ControllerError::Meeting(err));
            }
        };

        {
            let mut lease_slot = self
                .meetings
                .engine_lease
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(prev) = lease_slot.replace(engine_lease) {
                prev.release();
            }
        }
        self.meetings
            .insights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(outcome.meeting_id.clone(), outcome.cloud_enabled);

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.meeting_active = true;
            });
        }

        // Meter the microphone and system audio independently of transcript commits.
        if !demo {
            self.spawn_meeting_live_monitor(outcome.meeting_id.clone());
            self.call_meeting_started();
        }

        self.publish_event(
            AppEvent::MeetingStarted {
                meeting_id: outcome.meeting_id.clone(),
                title: title.clone(),
            },
            None,
        );
        self.event_emitter.emit(
            "meeting:updated",
            json!({
                "meetingId": outcome.meeting_id,
                "status": "live",
            }),
        );

        let meeting = self
            .meetings
            .repo
            .get(&outcome.meeting_id)?
            .ok_or_else(|| ControllerError::NotFound(outcome.meeting_id.clone()))?;
        let mut detail = self.build_meeting_detail(meeting)?;
        detail.has_insights = outcome.cloud_enabled;
        Ok(detail)
    }

    fn spawn_meeting_live_monitor(&self, meeting_id: String) {
        self.stop_meeting_live_monitor();
        let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut rx = self.meetings.audio_port.subscribe();
        let Some(mut captions) = self.meetings.engine.subscribe_captions(&meeting_id) else {
            return;
        };
        let emitter = Arc::clone(&self.event_emitter);
        let engine = Arc::clone(&self.meetings.engine);
        let cancel_flag = Arc::clone(&self.root_cancel_flag);
        let handle = rt_handle.spawn(async move {
            let mut last_mic_emit = Instant::now() - Duration::from_secs(1);
            let mut last_loop_emit = Instant::now() - Duration::from_secs(1);
            let mut monitor = tokio::time::interval(Duration::from_secs(1));
            monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut previous=None;
            let mut previous_notes = None;

            loop {
                if cancel_flag.load(Ordering::Acquire)
                    || engine.active_meeting_id().as_deref() != Some(meeting_id.as_str())
                {
                    break;
                }
                let frame = tokio::select! {
                    _ = monitor.tick() => {
                        let Some(status)=engine.capture_status(&meeting_id) else {break};
                        let notes = engine.note_taker_message(&meeting_id);
                        if notes != previous_notes {
                            emitter.emit("meeting:notes-status", json!({"meetingId":meeting_id,"message":notes}));
                            previous_notes = notes;
                        }
                        if previous.as_ref()!=Some(&status) {
                            emitter.emit("meeting:capture", json!({"meetingId":meeting_id,"capture":status}));
                            previous=Some(status);
                        }
                        continue;
                    }
                    changed = captions.changed() => {
                        if changed.is_err() {break;}
                        let latest = captions.borrow_and_update().clone();
                        emitter.emit("meeting:captions", json!({
                            "meetingId": meeting_id,
                            "captions": latest.into_iter().flatten().filter(|c|!c.committed && !c.text.is_empty()).collect::<Vec<_>>(),
                        }));
                        continue;
                    }
                    frame = rx.recv() => frame,
                };
                match frame {
                    Ok(frame) => {
                        let (source, last_emit) = match frame.channel {
                            AudioChannel::Me => ("mic", &mut last_mic_emit),
                            AudioChannel::Others => ("loopback", &mut last_loop_emit),
                        };
                        if last_emit.elapsed() >= Duration::from_millis(33) {
                            *last_emit = Instant::now();
                            let rms = compute_rms(&frame.samples_16k);
                            let level = (rms * 3.5).clamp(0.0, 1.0);
                            emitter.emit(
                                "audio:level",
                                json!({
                                    "level": level,
                                    "rms": rms,
                                    "source": source,
                                }),
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        *self
            .meetings
            .level_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }

    pub(super) fn stop_meeting_live_monitor(&self) {
        if let Some(handle) = self
            .meetings
            .level_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    pub(super) fn release_meeting_engine_lease(&self) {
        if let Some(lease) = self
            .meetings
            .engine_lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            lease.settle();
            lease.release();
        }
    }

    fn release_meeting_capture(&self, id: &str, status: &str) {
        self.release_meeting_engine_lease();
        self.release_meeting_speech();
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|snap| snap.meeting_active = false);
        self.publish_event(
            AppEvent::MeetingEnded {
                meeting_id: id.to_owned(),
                status: status.to_owned(),
            },
            None,
        );
    }

    pub async fn stop_meeting(&self, id: &str) -> ControllerResult<Option<UiMeetingDetail>> {
        if self.meetings.engine.active_meeting_id().as_deref() == Some(id) {
            // End can arrive from the tab, a shortcut, the tray or an agent.
            // Only the first caller may release the meeting's audio resources.
            let claim = match self.meetings.refinalize.claim(id) {
                Ok(claim) => claim,
                Err(_) if self.meetings.refinalize.is_busy(id) => {
                    return self.get_meeting_detail(id);
                }
                Err(err) => return Err(err.into()),
            };
            if self.meetings.engine.active_meeting_id().as_deref() != Some(id) {
                return self.get_meeting_detail(id);
            }
            self.stop_meeting_live_monitor();
            self.call_meeting_stopped();
            self.event_emitter.emit(
                "meeting:updated",
                json!({
                    "meetingId": id, "status": "processing", "backgroundAvailable": false,
                }),
            );
            let cancel = self.root_speech_cancel.token();
            let emitter = self.event_emitter.clone();
            let meeting_id = id.to_owned();
            let on_progress: ow_meeting::finalization::ProgressListener = Arc::new(move |doc| {
                emitter.emit(
                    "meeting:progress",
                    json!({
                        "meetingId": meeting_id,
                        "finalization": doc,
                    }),
                );
            });
            let mut released = false;
            let end_res = self
                .meetings
                .engine
                .end_with_handoff(&cancel, Some(on_progress), || {
                    self.release_meeting_capture(id, "completed");
                    released = true;
                    self.event_emitter.emit(
                        "meeting:updated",
                        json!({
                            "meetingId": id, "status": "processing", "backgroundAvailable": true,
                        }),
                    );
                })
                .await;
            let (status, finalization) = match end_res {
                Ok(ref outcome) => (
                    if outcome.capture_warning.is_some() {
                        "needs_recovery"
                    } else {
                        "completed"
                    },
                    outcome.finalization.status.as_str(),
                ),
                Err(_) if self.meetings.engine.active_meeting_id().is_none() => {
                    ("needs_recovery", "failed")
                }
                Err(err) => return Err(err.into()),
            };
            if !released {
                self.release_meeting_capture(id, status);
            }
            drop(claim);
            self.publish_event(
                AppEvent::MeetingFinalized {
                    meeting_id: id.to_owned(),
                    status: if finalization == "complete" {
                        "completed"
                    } else {
                        finalization
                    }
                    .to_owned(),
                    ok: finalization == "complete",
                },
                None,
            );
            self.event_emitter.emit(
                "meeting:updated",
                json!({ "meetingId": id, "status": status, "finalizationStatus": finalization }),
            );
            if status == "needs_recovery" {
                self.notify_recoverable_meetings_if_any();
            }
            if let Some(warning) = end_res?.capture_warning {
                self.emit_ui_event(
                    "toast",
                    json!({
                        "message": format!("Meeting transcription warning: {warning}"),
                        "tone": "warning",
                    }),
                );
            }
        }
        self.get_meeting_detail(id)
    }

    pub(crate) fn meeting_summary(
        &self,
        m: &DbMeeting,
        speakers: usize,
        word_count: i64,
        has_insights: bool,
        preview: bool,
    ) -> UiMeetingSummary {
        let duration_sec = match m.ended_at {
            Some(end) => {
                ((end - m.started_at)
                    .num_milliseconds()
                    .saturating_sub(m.paused_total_ms)
                    .max(0))
                    / 1000
            }
            None if !preview && matches!(m.status.as_str(), "active" | "paused") => self
                .meetings
                .engine
                .elapsed_seconds(&m.id)
                .unwrap_or_else(|| (Utc::now() - m.started_at).num_seconds().max(0)),
            None => (Utc::now() - m.started_at).num_seconds().max(0),
        };
        let finishing = self.meetings.refinalize.is_busy(&m.id);
        let status = match m.status.as_str() {
            "active" | "paused" | "starting" | "ending" | "finalizing" if finishing => {
                "processing".to_owned()
            }
            "needs_recovery" => "needs_recovery".to_owned(),
            "active" | "paused" | "starting" | "ending"
                if !preview
                    && m.spool_dir.is_some()
                    && self.meetings.engine.active_meeting_id().as_deref()
                        != Some(m.id.as_str())
                    && self.meetings.engine.lifecycle_state()
                        != ow_core::MeetingState::Starting
                    && host_index::origin(m.metadata_json.as_deref()).is_none() =>
            {
                "needs_recovery".to_owned()
            }
            "paused" => "paused".to_owned(),
            "active" | "starting" => {
                if self.meetings.engine.active_meeting_id().as_deref() == Some(m.id.as_str())
                    && self.meetings.engine.lifecycle_state() == ow_core::MeetingState::Paused
                {
                    "paused".to_owned()
                } else {
                    "live".to_owned()
                }
            }
            "ending" => "processing".to_owned(),
            _ => "completed".to_owned(),
        };
        let cloud_approved = !preview
            && self
                .meetings
                .insights
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&m.id)
                .copied()
                .unwrap_or(false);

        let origin = host_index::origin(m.metadata_json.as_deref());
        UiMeetingSummary {
            preview_text: None,
            content_match: false,
            has_recording_folder: None,
            has_audio: None,
            failed_start: m.status == "failed" && word_count == 0,
            origin_device_id: origin.as_ref().map(|o| o.device.clone()),
            origin_device_name: origin.as_ref().map(|o| o.name.clone()),
            reference: if !preview && origin.is_none() {
                self.reference(RecordKind::Meeting, &m.id)
            } else {
                None
            },
            id: m.id.clone(),
            title: m.title.clone(),
            started_at: m.started_at.to_rfc3339(),
            duration_sec,
            speaker_count: if preview { speakers } else { speakers.max(1) },
            word_count,
            background_available: status == "processing"
                && m.status == "finalizing"
                && self.meetings.engine.active_meeting_id().as_deref() != Some(m.id.as_str()),
            status,
            finalization_status: ow_meeting::state::saved_finalization_status(m),
            has_notes: !m.summary.trim().is_empty() || !m.notes.trim().is_empty(),
            has_insights: cloud_approved || has_insights,
            engine_label: m.asr_model.clone().unwrap_or_else(|| {
                if preview {
                    String::new()
                } else {
                    self.speech_scheduler.runtime_info().backend_id
                }
            }),
            audio_path: if preview {
                None
            } else {
                self.meeting_audio(m, origin.as_ref())
                    .map(|p| p.display().to_string())
            },
        }
    }

    fn meeting_audio(
        &self,
        meeting: &DbMeeting,
        origin: Option<&host_index::RecordOrigin>,
    ) -> Option<PathBuf> {
        if let Some(origin) = origin {
            return self
                .hosted_audio(origin, HostedKind::Meeting)
                .map(PathBuf::from);
        }
        let root = Path::new(meeting.spool_dir.as_deref()?);
        [
            "meeting-mix.wav",
            "mix.wav",
            "mic.wav",
            "session_mic.wav",
            "session_loopback.wav",
            "mic_session.wav",
            "loopback_session.wav",
            "mix_session.wav",
        ]
        .iter()
        .map(|name| root.join(name))
        .find(|p| p.is_file())
    }

    fn meeting_recording(
        &self,
        meeting: &DbMeeting,
    ) -> Option<ow_core::meeting_audio::MeetingAudio> {
        if let Some(origin) = host_index::origin(meeting.metadata_json.as_deref()) {
            let key = HostedKey {
                kind: HostedKind::Meeting,
                owner: origin.device,
                record: origin.record?,
            };
            let folders = {
                let settings = self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                ow_remote::host_folders::HostFolders::from_settings(&self.paths, &settings)
            };
            folders.meeting_audio(&key)
        } else {
            ow_meeting::playback::local_audio(&self.meetings.repo, meeting)
        }
    }

    pub fn play_meeting_audio(&self, id: &str) -> ControllerResult<bool> {
        let meeting = self
            .meetings
            .repo
            .get_by_origin(id, OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound("Meeting no longer available.".into()))?;
        let recording = self
            .meeting_recording(&meeting)
            .ok_or_else(|| ControllerError::NotFound("Meeting audio is unavailable.".into()))?;
        let audio =
            ow_meeting::playback::prepare(recording).map_err(ControllerError::InvalidInput)?;
        let state = self.audio_player.load_and_play(audio, 0)?;
        self.emit_audio_playback(&state);
        Ok(state.playing)
    }

    /// Resolve by saved ID so the webview cannot choose an arbitrary directory.
    pub fn meeting_audio_folder(&self, id: &str) -> ControllerResult<PathBuf> {
        let meeting = self
            .meetings
            .repo
            .get_by_origin(id, OriginFilter::All)?
            .ok_or_else(|| ControllerError::NotFound("Meeting no longer available.".into()))?;
        if host_index::origin(meeting.metadata_json.as_deref()).is_none()
            && let Some(root) = ow_meeting::playback::local_recording_folder(&meeting)
        {
            return Ok(root.to_owned());
        }
        self.meeting_recording(&meeting)
            .and_then(|audio| audio.folder().map(Path::to_owned))
            .filter(|p| p.is_absolute() && p.is_dir())
            .ok_or_else(|| {
                ControllerError::NotFound("The recording folder is no longer available.".into())
            })
    }

    fn build_meeting_detail(&self, m: DbMeeting) -> ControllerResult<UiMeetingDetail> {
        self.meeting_detail_from(m, &self.meetings.repo, false)
    }

    pub(crate) fn meeting_detail_from(
        &self,
        m: DbMeeting,
        repo: &MeetingsRepository,
        preview: bool,
    ) -> ControllerResult<UiMeetingDetail> {
        let segments = repo.displayed_segments(&m.id)?;
        let insights = repo.list_insights(&m.id, None)?;
        let speakers = repo.list_speakers(&m.id)?;

        let word_count: i64 = segments
            .iter()
            .map(|s| s.text.split_whitespace().count() as i64)
            .sum();
        let card = self.meeting_summary(
            &m,
            speakers.len(),
            word_count,
            !insights.is_empty(),
            preview,
        );
        let ui_segments = segments
            .into_iter()
            .map(|seg| {
                let channel_label = if seg.channel == "mic" {
                    "You"
                } else {
                    "Others"
                };
                let speaker = seg
                    .speaker_label
                    .unwrap_or_else(|| channel_label.to_owned());
                let speaker_key = seg.speaker_id.as_ref().and_then(|id| {
                    speakers
                        .iter()
                        .find(|s| &s.id == id)
                        .map(|s| s.speaker_key.clone())
                });
                let speaker_color = if seg.channel == "mic" {
                    "var(--ow-accent)".to_owned()
                } else {
                    "var(--ow-success)".to_owned()
                };
                UiMeetingSpeakerSegment {
                    id: seg.id,
                    speaker_key,
                    channel_label: channel_label.to_owned(),
                    speaker,
                    speaker_color,
                    start_sec: seg.start_ms as f64 / 1000.0,
                    end_sec: seg.end_ms as f64 / 1000.0,
                    text: seg.text,
                }
            })
            .collect();

        let ui_insights: Vec<UiMeetingInsight> = insights
            .into_iter()
            .map(|ins| UiMeetingInsight {
                id: ins.id,
                kind: ins.kind,
                text: if ins.content.is_empty() {
                    ins.title
                } else {
                    ins.content
                },
                owner: None,
                timestamp_sec: None,
            })
            .collect();

        let has_audio =
            !preview && (card.audio_path.is_some() || self.meeting_recording(&m).is_some());
        let finalization = ow_meeting::state::saved_finalization(&m);
        let (notes_markdown, captured_notes_markdown) = ow_meeting::state::saved_notes(&m);
        // A paired preview can carry exactly the same ID as a local record.
        let local =
            !preview && card.origin_device_id.is_none() && card.origin_device_name.is_none();
        let agent_annotation = if local {
            // An unreadable optional annotation must not block opening the transcript.
            self.history_repo
                .get_annotation("meeting", &m.id)
                .ok()
                .flatten()
        } else {
            None
        };

        Ok(UiMeetingDetail {
            capture: self.meetings.engine.capture_status(&card.id),
            note_taker_message: self.meetings.engine.note_taker_message(&card.id),
            id: card.id,
            origin_device_id: card.origin_device_id,
            origin_device_name: card.origin_device_name,
            reference: card.reference,
            title: card.title,
            started_at: card.started_at,
            duration_sec: card.duration_sec,
            speaker_count: card.speaker_count,
            word_count: card.word_count,
            status: card.status,
            finalization_status: card.finalization_status,
            background_available: card.background_available,
            finalization,
            has_notes: card.has_notes || !captured_notes_markdown.is_empty(),
            has_insights: card.has_insights,
            engine_label: card.engine_label,
            audio_path: card.audio_path,
            has_audio,
            has_recording_folder: local
                && ow_meeting::playback::local_recording_folder(&m).is_some(),
            agent_annotation,
            reader_revision: m.updated_at.to_rfc3339(),
            speakers: speakers
                .into_iter()
                .map(|s| ow_meeting::state::reader::ReaderSpeaker {
                    key: Some(s.speaker_key),
                    name: s.display_name,
                })
                .collect(),
            reader_report: ow_meeting::export::reader_report(&m),
            summary_markdown: m.summary,
            notes_markdown,
            captured_notes_markdown,
            segments: ui_segments,
            insights: ui_insights,
        })
    }
}
