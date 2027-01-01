//! Recording a dictation, finishing it and delivering the text.

use super::*;
use ow_automation::hooks::filters::FilterStageRun;

/// The recorder and everything one recording needs until its text is delivered.
pub(crate) struct Dictation {
    pub(super) recorder: Mutex<AudioRecorder>,
    pub(super) recorder_callbacks: RecorderCallbacks,
    pub(super) preview: Arc<Mutex<StreamingPreviewMachine>>,
    pub(super) recording_id: Arc<Mutex<Option<String>>>,
    pub(super) preview_options: Arc<Mutex<TranscribeOptions>>,
    pub(super) state: Mutex<DictationStateMachine>,
    pub(super) active: Mutex<DictationSlot>,
    pub(super) rule_take: Mutex<Option<super::rules::RuleTake>>,
    pub(crate) recent: ow_db::last_dictation::RecentDictation,
    pub(super) context: ContextCapture,
    pub(super) corrections: Arc<Mutex<ai_dict::CorrectionTracker>>,
    pub(super) auto_paste: Arc<Mutex<AutoPasteEngine<DynClipboard, DynSyntheticKeys>>>,
}

/// Deliver a reply to the original app only while that target still has focus.
struct DesktopReply {
    emitter: Arc<dyn EventEmitter>,
    target: Option<FocusSnapshot>,
    focus: Arc<dyn FocusContextPort>,
    paste: Arc<Mutex<AutoPasteEngine<DynClipboard, DynSyntheticKeys>>>,
}

impl ow_automation::actions::runtime::ReplySink for DesktopReply {
    fn scratchpad(&self, text: &str) {
        self.emitter.emit(
            "window:control",
            json!({"action":"show_in_scratchpad","text":text}),
        );
    }

    fn paste(&self, answer: &str) -> Result<(), &'static str> {
        let actual = self.focus.capture_focus().ok().flatten();
        let target = self
            .target
            .as_ref()
            .filter(|f| !f.app_id.trim().is_empty())
            .ok_or("couldn't confirm the app")?;
        if !ow_platform::focus::same_target(actual.as_ref(), Some(target)) {
            return Err("the app changed");
        }
        self.paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_and_restore_with_delay(answer, None, Some(target), std::thread::sleep)
            .map(|_| ())
            .map_err(|_| "couldn't paste it")
    }
}

enum RoutedDictation {
    Action(Box<AutomationActionItem>, String),
    Paste,
    /// The user declined to send the words to the judge, which cancels the job
    /// (`a19-explicit-routing`).
    Canceled,
    /// Routing could not run; the message says why and the words are pasted.
    Unavailable(String),
}

/// Stop transfers ownership of the capture to its worker under the same
/// lock that Cancel uses. Only that worker may clean up the journal.
#[derive(Default)]
pub(super) struct DictationSlot {
    pub(super) recording: Option<ActiveDictation>,
    pub(super) finishing: Option<Arc<FinishingDictation>>,
}

pub(super) struct FinishingDictation {
    requested_at: Instant,
    cancel_started: std::sync::OnceLock<Instant>,
    job_id: JobId,
    post_roll: Option<ow_audio::recorder::PostRollCancel>,
    speech: CancellationSource,
    cleanup: AiCancelToken,
    action: ActionRun,
    cancel_notice: std::sync::Once,
    overlay_dismissed: std::sync::Once,
}

/// Keep meeting audio silent from before the dictation stream opens until it
/// closes, including post-roll. A failed open must also release the mute.
pub(super) struct PrivateMeetingMic(Arc<dyn MeetingAudioPort>);

impl Drop for PrivateMeetingMic {
    fn drop(&mut self) {
        self.0.set_mic_private(false);
    }
}

pub(super) struct ActiveDictation {
    pub(super) job_id: JobId,
    pub(super) source: JobSource,
    pub(super) private_mic: Option<PrivateMeetingMic>,
    pub(super) prefetch:
        Option<tokio::sync::oneshot::Receiver<ow_platform::clipboard::ClipboardPrefetch>>,
    pub(super) incremental: Option<IncrementalDictation>,
    pub(super) remote: Option<ow_remote::backend::RemoteRecording>,
    pub(super) focus: Option<FocusSnapshot>,
    pub(super) paste_target: Option<FocusSnapshot>,
    pub(super) started_at: DateTime<Utc>,
    pub(super) command_mode: bool,
    pub(super) route_by_voice: bool,
    pub(super) ask_on_action_name: bool,
    pub(super) target_action_id: Option<String>,
    /// Output format chosen when the recording started.
    pub(super) profile: Option<RecordingProfile>,
    pub(super) _activity_guard: ActivityGuard,
}

impl AppController {
    /// Recover any unacknowledged dictation recording journals left over from a prior crash
    /// (`A04-35`) and persist them as `failed_recording` history rows ready for Retry.
    pub fn recover_unacknowledged_recordings(&self) -> Vec<UiHistoryEntry> {
        self.recover_capture(None, true)
    }

    pub(super) fn recover_capture(&self, id: Option<&str>, retry: bool) -> Vec<UiHistoryEntry> {
        let recovered = match recover_recordings(
            &self.paths.recorded_audio_file(),
            &self.save_folders().recordings,
            id,
        ) {
            Ok(list) => list,
            Err(err) => {
                warn!("Recording journal recovery warning: {err}");
                return Vec::new();
            }
        };
        // An interrupted command or action must never become a dictation
        // retry. Keep its recovered file in Recordings.
        if !retry {
            return Vec::new();
        }
        let mut created = Vec::new();
        for session in recovered {
            let duration_s = if session.format.sample_rate > 0 {
                session.num_frames as f64 / f64::from(session.format.sample_rate)
            } else {
                0.0
            };
            let duration_ms = (duration_s * 1000.0).round() as i64;
            let meta = json!({
                "recovered": true,
                "failed": true,
                "journal_id": session.journal_id,
                "num_frames": session.num_frames,
            });
            match self.history_repo.insert(NewHistoryEntry {
                id: None,
                created_at: Some(Utc::now()),
                raw_text: String::new(),
                cleaned_text: None,
                show_original: false,
                title: Some("Recovered Recording (Retry available)".to_owned()),
                source: Some("failed_recording".to_owned()),
                duration_ms: Some(duration_ms),
                word_count: Some(0),
                engine: None,
                model: None,
                language: None,
                app_name: None,
                window_title: None,
                audio_path: Some(session.wav_path.display().to_string()),
                tags: vec!["recovered".to_owned(), "failed_recording".to_owned()],
                starred: false,
                archived: false,
                metadata_json: Some(meta.to_string()),
            }) {
                Ok(saved) => {
                    let ui_entry = self.history_to_ui(saved);
                    self.event_emitter.emit(
                        "history:changed",
                        json!({ "action": "created", "entryId": ui_entry.id }),
                    );
                    created.push(ui_entry);
                }
                Err(err) => {
                    warn!("Failed to record recovered dictation in history: {err}");
                }
            }
        }
        created
    }

    /// Copy the raw (pre-cleanup) text of the last completed dictation to the clipboard.
    /// Falls back to the most recent persisted history entry if the volatile cache is empty.
    pub fn copy_last_raw_dictation(&self) -> ControllerResult<Option<String>> {
        let cached = self.latest_dictation()?.map(|entry| entry.raw);
        let last = match cached {
            Some(raw) if !raw.trim().is_empty() => Some(raw),
            _ => self
                .history_repo
                .list(&HistoryFilter {
                    limit: 1,
                    ..HistoryFilter::default()
                })?
                .entries
                .into_iter()
                .next()
                .map(|e| e.raw_text)
                .filter(|raw| !raw.trim().is_empty()),
        };
        if let Some(ref raw) = last {
            let paste = self
                .dictation
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            paste.clipboard().port().write_text(raw)?;
        }
        Ok(last)
    }

    /// A profile or action shortcut starts a recording and, pressed again, stops it. A transform
    /// shortcut rewrites the selection. Failures reach the user as a toast.
    pub fn run_saved_shortcut(&self, binding: &str) {
        let result = if let Some(id) = binding.strip_prefix("text_transform:") {
            self.run_transform_on_selection(id)
                .inspect_err(|err| self.report_dictation_error(err))
        } else if self.get_dictation_state() == DictationState::Recording {
            self.stop_dictation().map(|_| ())
        } else if let Some(id) = binding.strip_prefix("cleanup_profile:") {
            self.start_profile_dictation_from(id, JobSource::Hotkey)
                .map(|_| ())
        } else if let Some(id) = binding.strip_prefix("action:") {
            self.start_action_dictation(id.to_owned()).map(|_| ())
        } else {
            Ok(())
        };
        if let Err(err) = result {
            warn!("Shortcut {binding} failed: {err}");
        }
    }

    /// Record once from a profile tile or shortcut. Leave Start unchanged.
    pub fn start_profile_dictation(&self, profile_id: &str) -> ControllerResult<DictationState> {
        self.start_profile_dictation_from(profile_id, JobSource::Ui)
    }

    pub(crate) fn start_profile_dictation_from(
        &self,
        profile_id: &str,
        source: JobSource,
    ) -> ControllerResult<DictationState> {
        let profile = RecordingProfile::resolve(&self.core_settings_snapshot(), profile_id)
            .ok_or_else(|| {
                ControllerError::NotFound("Cleanup profile no longer exists.".to_owned())
            });
        profile
            .and_then(|p| self.start_dictation_inner(false, false, None, Some(p), source))
            .inspect_err(|err| self.report_dictation_error(err))
    }

    fn reply_sink(&self, target: Option<FocusSnapshot>) -> DesktopReply {
        DesktopReply {
            emitter: Arc::clone(&self.event_emitter),
            target,
            focus: Arc::clone(&self.focus_context),
            paste: Arc::clone(&self.dictation.auto_paste),
        }
    }

    /// Run a saved action on words a program sent. The user still confirms actions that ask first.
    pub(crate) fn run_program_action(
        &self,
        action_id: &str,
        text: &str,
        source: JobSource,
    ) -> ControllerResult<String> {
        let item = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == action_id && a.enabled)
            .ok_or_else(|| ControllerError::NotFound("That action was not found.".into()))?;
        let action = item.to_action();
        let prefix = if source == JobSource::Api {
            "api"
        } else {
            "mcp"
        };
        let job_id = JobId::from(format!("{prefix}-{}", Uuid::new_v4()));
        let context = ow_automation::actions::runtime::ActionExecutionContext {
            job_id: job_id.clone(),
            source,
            text: text.to_owned(),
            raw_text: None,
            language: String::new(),
            html: None,
            selection: None,
            app: None,
            program_words: true,
        };
        let settings = self.core_settings_snapshot();
        let runtime = Arc::clone(&self.action_runtime);
        // Account for the job before returning its ID, even if Cancel arrives
        // before the asynchronous worker receives its first poll.
        let pending = runtime
            .begin_background(&action.name)
            .map_err(|e| ControllerError::InvalidInput(e.into()))?;
        let sink = self.reply_sink(None);
        crate::hotkeys_runtime::spawn_async(async move {
            let done = runtime
                .execute_controlled(&action, &context, &settings, Some(&sink), &pending.run)
                .await;
            drop(pending);
            if done.output_target == ow_automation::actions::ActionOutput::Notice && done.ok {
                sink.emitter
                    .emit("toast", json!({"message":done.message,"tone":"info"}));
            }
            if !done.ok && !done.stopped {
                warn!(
                    "An action a program started did not finish: {}",
                    done.message
                );
            }
        });
        Ok(job_id.as_str().to_owned())
    }

    #[must_use]
    pub fn get_dictation_state(&self) -> DictationState {
        self.dictation
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state()
    }

    /// Link live API responses to the same job the recording events carry.
    pub(crate) fn recording_identifiers(&self) -> (Option<String>, Option<String>) {
        let slot = self
            .dictation
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(recording) = &slot.recording {
            return (
                Some(recording.job_id.as_str().to_owned()),
                recording.target_action_id.clone(),
            );
        }
        (
            slot.finishing
                .as_ref()
                .map(|job| job.job_id.as_str().to_owned()),
            None,
        )
    }

    pub(crate) fn input_priority(&self) -> Vec<ow_audio::DeviceKey> {
        let preferences = input_preferences(
            &self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        preferences
            .into_capture_keys(|| self.audio_backend.list_input_devices().unwrap_or_default())
    }

    pub(crate) fn input_priority_for(
        &self,
        devices: &[ow_audio::AudioDevice],
    ) -> Vec<ow_audio::DeviceKey> {
        input_preferences(&self.core_settings_snapshot()).capture_keys(devices)
    }

    pub fn start_dictation(&self) -> ControllerResult<DictationState> {
        self.start_dictation_from(JobSource::Ui)
    }

    pub(crate) fn start_dictation_from(
        &self,
        source: JobSource,
    ) -> ControllerResult<DictationState> {
        self.start_dictation_inner(false, false, None, None, source)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    /// Start a Command Mode dictation session (spoken instruction over current selection / cursor).
    pub fn start_command_dictation(&self) -> ControllerResult<DictationState> {
        self.start_dictation_inner(true, false, None, None, JobSource::Ui)
    }

    pub fn voice_routing_status(&self) -> ow_automation::actions::routing::RoutingStatus {
        let settings = self.core_settings_snapshot();
        let enabled = settings.automation.voice_routing_enabled;
        let judge_ready = enabled
            && settings.meetings.typesafe_enabled
            && (self
                .voice_route_judge
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
                || self.build_fast_judge(&settings).is_some());
        let shortcut = settings
            .resolved_hotkeys(ow_core::TargetOs::current())
            .get("route_record")
            .is_some_and(|s| !s.trim().is_empty());
        ow_automation::actions::routing::desktop_routing_status(
            enabled,
            judge_ready,
            self.list_automation_actions().iter().any(|a| a.enabled),
            shortcut,
            settings.automation.voice_routing_confirm_on_dictation,
        )
    }

    /// Start an explicit Route-by-Voice dictation session (`a19-explicit-routing`).
    pub fn start_route_by_voice_dictation(&self) -> ControllerResult<DictationState> {
        self.start_route_by_voice_from(JobSource::Hotkey)
    }

    pub(crate) fn start_route_by_voice_from(
        &self,
        source: JobSource,
    ) -> ControllerResult<DictationState> {
        let status = self.voice_routing_status();
        if !status.ready {
            self.emit_ui_event("toast", json!({"message":status.message, "tone":"warning"}));
            return Err(ControllerError::InvalidInput(status.message));
        }
        self.start_dictation_inner(false, true, None, None, source)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    // Tray and global hotkey callers have no command response in the webview.
    fn report_dictation_error(&self, err: &ControllerError) {
        if self.speech_router.active_route() == crate::speech_router::ActiveSpeechRoute::Remote
            && !self.speech_router.remote_backend().connected()
        {
            self.retry_remote_link(true);
            self.emit_remote_status();
            self.emit_ui_event("speech:status", json!(self.get_runtime_status()));
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        self.emit_ui_event("toast", json!({"message":err.to_string(),"tone":"warning"}));
    }

    /// Start an action-targeted dictation session (`a19-confirmed-actions`).
    pub fn start_action_dictation(&self, action_id: String) -> ControllerResult<DictationState> {
        self.start_action_dictation_from(&action_id, JobSource::Hotkey)
    }

    pub fn start_action_dictation_from(
        &self,
        action_id: &str,
        source: JobSource,
    ) -> ControllerResult<DictationState> {
        let target = self
            .list_automation_actions()
            .into_iter()
            .find(|a| a.id == action_id && a.enabled)
            .ok_or_else(|| ControllerError::NotFound("That action is unavailable.".into()))?;
        if !source.is_user_started() && !self.takes_program_words(&target) {
            return Err(ControllerError::InvalidInput(
                ow_automation::actions::runtime::PROGRAM_WORDS_REFUSED_MESSAGE.to_owned(),
            ));
        }
        self.start_dictation_inner(false, false, Some(target), None, source)
            .inspect_err(|err| self.report_dictation_error(err))
    }

    fn start_dictation_inner(
        &self,
        command_mode: bool,
        route_by_voice: bool,
        target_action: Option<AutomationActionItem>,
        profile: Option<RecordingProfile>,
        source: JobSource,
    ) -> ControllerResult<DictationState> {
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "RustyWhisper is shutting down.".to_owned(),
            ));
        }
        let _change = self
            .runtime_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.check_desktop_maintenance()?;
        let _ = self.stop_mic_test();
        // `A04-07`: always stop any active audio playback before recording.
        self.audio_player.stop();
        if self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|w| w.recorder.is_some())
        {
            return Err(ControllerError::Busy(
                "Finish the active walkthrough first.".into(),
            ));
        }
        let status = self.get_runtime_status();
        if !status.ready {
            return Err(ControllerError::Busy(status.message));
        }
        // Activity gate check (blocks during backup/shutdown/etc.)
        {
            let activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(reason) = activity.snapshot().refuse_dictation() {
                return Err(ControllerError::Busy(reason.to_owned()));
            }
        }

        let activity_guard = self
            .backup_gate
            .try_acquire_activity(GateActivity::Dictation)?;

        // Transition dictation state machine Idle -> Recording
        {
            let mut sm = self
                .dictation
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.transition(DictationState::Recording)
                .map_err(|err| ControllerError::Busy(err.to_string()))?;
        }

        let job_id = JobId::from(format!("dict-{}", Uuid::new_v4()));
        // Keep only the target for choosing the paste method when app awareness is off.
        let paste_target = self
            .focus_context
            .capture_focus()
            .ok()
            .flatten()
            .map(identity_only);
        let focus = paste_target
            .clone()
            .filter(|_| self.core_settings_snapshot().paste.app_context_enabled);
        let plain = !command_mode && !route_by_voice && target_action.is_none();
        let ask_on_action_name = plain
            && source.is_user_started()
            && profile.is_none()
            && !self.meetings.engine.is_active()
            && self.desktop_consent_gate.allow_auto_routing();
        let (profile, mut destination) = if plain && profile.is_none() {
            self.dictation_profile(focus.as_ref())
        } else {
            (
                profile,
                target_action
                    .as_ref()
                    .and_then(AutomationActionItem::recording_destination),
            )
        };
        let target_action_id = target_action.map(|action| action.id);

        let in_meeting = self.meetings.engine.is_active();
        // Start live preview session if enabled, carrying the active dictation language.
        let (streaming_enabled, preview_chunk_seconds, preview_lang, echo_enabled, prefetch) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lang = self.dictation_preferences(&s).current().to_owned();
            // Only the finalized buffer has had speaker audio removed.
            (
                s.audio.streaming_enabled
                    && status.live_preview_supported
                    && !s.audio.audio_echo_cancellation
                    && !in_meeting,
                s.audio.streaming_chunk_duration,
                Some(lang),
                s.audio.audio_echo_cancellation,
                plain && s.paste.auto_paste && s.paste.restore_clipboard,
            )
        };
        let router = self.speech_router.clone();
        let route = router.route_generation();
        let local = router.local_backend();
        let can_follow = !in_meeting
            && !echo_enabled
            && router.active_route() == crate::speech_router::ActiveSpeechRoute::Local
            && IncrementalDictation::supported(local.as_ref(), streaming_enabled);
        let options = TranscribeOptions {
            language: preview_lang,
            phrases: if streaming_enabled || can_follow {
                self.recognition_phrases()
            } else {
                Vec::new()
            },
            ..Default::default()
        };
        *self
            .dictation
            .preview_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = options.clone();
        let remote = (router.active_route() == crate::speech_router::ActiveSpeechRoute::Remote)
            .then(|| {
                let emitter = self.event_emitter.clone();
                router.remote_backend().reserve_recording(move |message| {
                    emitter.emit("toast", json!({"message":message, "tone":"warning"}));
                })
            });
        if streaming_enabled {
            let emitter = Arc::clone(&self.event_emitter);
            StreamingPreviewMachine::start_live(
                &self.dictation.preview,
                job_id.as_str(),
                preview_chunk_seconds,
                self.speech_router.preview_backend(),
                move |snapshot| {
                    emitter.emit(
                        "dictation:preview",
                        json!({
                            "stable": snapshot.stable_prefix,
                            "tail": snapshot.hypothesis_tail,
                            "text": snapshot.full_text,
                        }),
                    );
                },
            );
            *self
                .dictation
                .recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(job_id.as_str().to_owned());
        } else {
            *self
                .dictation
                .recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }

        let private_mic = (in_meeting
            && self.core_settings_snapshot().meetings.meeting_quick_record != "shared")
            .then(|| {
                self.meetings.audio_port.set_mic_private(true);
                PrivateMeetingMic(Arc::clone(&self.meetings.audio_port))
            });

        if in_meeting {
            destination = Some(
                if private_mic.is_some() {
                    "Quick Record · Private"
                } else {
                    "Quick Record · Shared"
                }
                .to_owned(),
            );
        }

        // Start audio recorder
        let start_res = {
            let mut recorder = self
                .dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recorder.set_input_priority(self.input_priority());
            if let Some(owner) = self.capture_owner.get() {
                let owner = owner.clone();
                let id = job_id.clone();
                let mut callbacks = self.dictation.recorder_callbacks.clone();
                callbacks.on_error = Some(Arc::new(move |_| {
                    let owner = owner.clone();
                    let id = id.clone();
                    // The recorder can fire this on its own worker or during
                    // startup. Neither thread can join or lock itself.
                    let _ = std::thread::Builder::new()
                        .name("ow-capture-recovery".into())
                        .spawn(move || {
                            if let Some(controller) = owner.upgrade() {
                                // Let start_dictation_inner publish the job first.
                                drop(
                                    controller
                                        .runtime_change
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                                );
                                let _ = controller.stop_dictation_job(Some(&id));
                            }
                        });
                }));
                recorder.set_callbacks(callbacks);
            }
            recorder.start()
        };
        if let Err(err) = start_res {
            self.dictation
                .preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .release_recording(job_id.as_str());
            *self
                .dictation
                .recording_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            let mut sm = self
                .dictation
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.cancel();
            return Err(ControllerError::Audio(err));
        }
        // The mic is live. Signal both immediately, before incremental
        // transcription setup and recording event subscribers.
        let mut overlay = json!({"state":if command_mode { "CommandMode" } else { "Recording" }});
        if let Some(label) = destination {
            overlay["recordingDestination"] = json!(label);
        }
        self.emit_overlay(overlay);
        self.play_cue(Cue::Start);
        let incremental = if can_follow {
            let reader = self
                .dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recording_pcm();
            let meeting = self.meetings.engine.clone();
            reader.and_then(|pcm| {
                IncrementalDictation::start(
                    local,
                    self.speech_scheduler.clone(),
                    options,
                    streaming_enabled,
                    move || router.route_generation() == route && !meeting.is_active(),
                    move |start, len| pcm.window(start, len),
                )
            })
        } else {
            None
        };

        {
            let mut active = self
                .dictation
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.recording = Some(ActiveDictation {
                job_id: job_id.clone(),
                source,
                private_mic,
                prefetch: prefetch.then(|| self.prefetch_clipboard()),
                incremental,
                remote,
                focus,
                paste_target,
                started_at: Utc::now(),
                command_mode,
                route_by_voice,
                ask_on_action_name,
                target_action_id: target_action_id.clone(),
                profile,
                _activity_guard: activity_guard,
            });
        }

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = true;
            });
        }

        let mode_str = if command_mode {
            "command"
        } else if target_action_id.is_some() {
            "action"
        } else {
            "dictation"
        };
        let route = if route_by_voice {
            if source.is_user_started() {
                "hotkey"
            } else {
                "api"
            }
        } else if ask_on_action_name {
            "auto"
        } else {
            ""
        };
        let ev = AppEvent::RecordingStarted {
            job_id,
            mode: mode_str.to_owned(),
            action_id: target_action_id,
            source,
            route: route.to_owned(),
        };
        self.publish_event(ev, None);
        self.emit_dictation_state(DictationState::Recording);
        Ok(DictationState::Recording)
    }

    /// Bind recorder failures to the lifetime of this desktop controller.
    pub fn enable_capture_recovery(self: &Arc<Self>) {
        let _ = self.capture_owner.set(Arc::downgrade(self));
    }

    pub fn stop_dictation(&self) -> ControllerResult<StopDictationResponse> {
        self.stop_dictation_job(None)
    }

    pub(super) fn stop_dictation_job(
        &self,
        expected: Option<&JobId>,
    ) -> ControllerResult<StopDictationResponse> {
        let requested_at = Instant::now();
        let (active, finish) = {
            let mut slot = self
                .dictation
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(active) = slot
                .recording
                .take_if(|recording| expected.is_none_or(|id| id == &recording.job_id))
            else {
                return Ok(StopDictationResponse {
                    state: self.get_dictation_state(),
                    entry: None,
                });
            };
            let finish = Arc::new(FinishingDictation {
                requested_at,
                cancel_started: Default::default(),
                job_id: active.job_id.clone(),
                post_roll: self
                    .dictation
                    .recorder
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .post_roll_cancel(),
                speech: CancellationSource::new(),
                cleanup: AiCancelToken::new(),
                action: ActionRun::default(),
                cancel_notice: std::sync::Once::new(),
                overlay_dismissed: std::sync::Once::new(),
            });
            slot.finishing = Some(finish.clone());
            // Acknowledge the accepted Stop before post-roll and export.
            // Queue both signals before a concurrent Cancel can take over.
            self.emit_overlay(json!({"state":"Processing", "processingStage":"processing"}));
            self.play_cue(Cue::Finish);
            (active, finish)
        };

        let wav = self
            .save_folders()
            .recordings
            .join(format!("recording_{}.wav", active.job_id.as_str()));
        let job_id = active.job_id.clone();
        let retry_capture =
            !active.command_mode && active.target_action_id.is_none() && !active.route_by_voice;
        let result = self.finalize_dictation(active, &wav, &finish);
        // Errors and early exits also close the cancellation window.
        let result = if self.settle_dictation(&finish).is_err() {
            self.finish_canceled_dictation(&finish)
        } else {
            result
        };
        self.dictation
            .preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_recording(job_id.as_str());
        if result.is_err() {
            let mut recorder = self
                .dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = recorder.journal_id();
            recorder
                .preserve_journal_for_recovery()
                .unwrap_or_else(|e| warn!("Recording recovery: {e}"));
            drop(recorder);
            if let Some(id) = id
                && matches!(
                    result,
                    Err(ControllerError::Audio(ow_audio::AudioError::CaptureFailed(
                        _
                    )))
                )
            {
                self.recover_capture(Some(&id), retry_capture);
            }
        }
        if let Err(err) = self.history_repo.enforce_retention(
            &self.save_folders().recordings,
            &self.core_settings_snapshot().audio,
        ) {
            warn!("Cannot apply recording limits: {err}");
        }
        if result.is_err() {
            self.event_emitter.emit(
                "history:changed",
                json!({"action":"updated","entryId":job_id.as_str()}),
            );
        }
        self.dismiss_dictation_overlay(&finish);
        self.finish_dictation_idle();
        if let Some(started) = finish.cancel_started.get() {
            self.diagnostics
                .record(&[("cancel_s", started.elapsed().as_secs_f64())]);
        }
        result.inspect_err(|err| self.report_dictation_error(err))
    }

    /// After settlement Cancel must leave the decided result alone, including
    /// while a history write commits or the paste is in flight.
    fn settle_dictation(&self, finish: &FinishingDictation) -> ControllerResult<()> {
        let mut slot = self
            .dictation
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.finishing = None;
        Ok(finish.speech.token().check()?)
    }

    // A fast worker can wake up before the shortcut thread finishes notifying
    // listeners. Whichever arrives first announces cancellation before failure.
    fn announce_dictation_cancel(&self, finish: &FinishingDictation) {
        finish.cancel_notice.call_once(|| {
            self.emit_overlay_moment("MomentCanceled", None, None);
            self.play_cue(Cue::Cancel);
            self.dictation
                .preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .cancel_recording(finish.job_id.as_str());
            self.publish_event(
                AppEvent::RecordingCanceled {
                    job_id: finish.job_id.clone(),
                },
                None,
            );
        });
    }

    fn finish_canceled_dictation(
        &self,
        finish: &FinishingDictation,
    ) -> ControllerResult<StopDictationResponse> {
        self.announce_dictation_cancel(finish);
        let job_id = &finish.job_id;
        // As in Python, once decoding has begun, retain the WAV in Recordings
        // but remove the provisional retry row without deleting its audio.
        self.publish_event(
            AppEvent::TranscriptionFailed {
                job_id: job_id.clone(),
                error: ow_core::events::TranscriptionFailureKind::Canceled,
                message: Some("Transcription canceled".into()),
            },
            None,
        );
        if self.history_repo.delete(job_id.as_str())? {
            self.event_emitter.emit(
                "history:changed",
                json!({"action":"deleted","entryId":job_id.as_str()}),
            );
        }
        Ok(StopDictationResponse {
            state: DictationState::Idle,
            entry: None,
        })
    }

    fn fail_dictation(
        &self,
        finish: &FinishingDictation,
        err: ow_engine::EngineError,
    ) -> ControllerResult<StopDictationResponse> {
        self.settle_dictation(finish)?;
        self.publish_event(
            AppEvent::TranscriptionFailed {
                job_id: finish.job_id.clone(),
                error: ow_core::events::TranscriptionFailureKind::Failed,
                message: Some(err.to_string()),
            },
            None,
        );
        self.emit_overlay_moment(
            "Error",
            None,
            Some("Transcription failed. Retry the recording from History."),
        );
        Err(ControllerError::Engine(err))
    }

    fn finalize_dictation(
        &self,
        mut active: ActiveDictation,
        wav: &Path,
        finish: &FinishingDictation,
    ) -> ControllerResult<StopDictationResponse> {
        let cancel = finish.speech.token();
        let processing_at = Instant::now();
        // 1. Stop audio recorder and capture PCM samples.
        self.hotkey_runtime.notify_recording_ended();

        let recording = {
            let mut recorder = self
                .dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recorder.stop_and_finalize(Some(wav))
        };
        drop(active.private_mic.take());
        *self
            .dictation
            .recording_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let recording: RecordingResult = recording?;
        self.diagnostics.record(&[
            ("captured_frames", recording.captured_frames as f64),
            ("dropped_frames", recording.dropped_frames as f64),
            ("device_switches", recording.device_switches as f64),
            ("input_overflows", recording.input_overflows as f64),
        ]);
        if let Some(early) = &active.incremental {
            early.stop();
        }
        if cancel.is_canceled() {
            // Cancellation raced the WAV export, before transcription began.
            if let Some(path) = recording.wav_path {
                let _ = std::fs::remove_file(path);
            }
            self.dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .discard_journal()?;
            return Err(ow_engine::EngineError::Canceled.into());
        }
        let native = self
            .dictation
            .preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_native(active.job_id.as_str());
        // Overlap the opt-in accessibility request with speech inference.
        let read = active
            .focus
            .as_ref()
            .filter(|_| !active.command_mode)
            .and_then(|focus| {
                self.dictation.context.request(
                    Arc::clone(&self.focus_context),
                    focus,
                    &self.core_settings_snapshot().paste,
                    false,
                )
            });
        if recording.echo_status == ow_audio::echo::EchoStatus::Unavailable {
            self.emit_ui_event(
                "toast",
                json!({
                    "message": "Echo cancellation unavailable. Using microphone audio only.",
                    "tone": "warning"
                }),
            );
        }

        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = false;
                snap.transcribing = true;
            });
        }

        self.publish_event(
            AppEvent::RecordingStopped {
                job_id: active.job_id.clone(),
                duration_s: Some(recording.duration_secs),
            },
            None,
        );

        // Commit a recoverable entry first. A crash or failed transcription
        // leaves the same clip available to retry after restarting.
        let pending = self
            .history_repo
            .insert(NewHistoryEntry {
                id: Some(active.job_id.as_str().to_owned()),
                source: Some("failed_recording".into()),
                duration_ms: Some((recording.duration_secs * 1000.0).round() as i64),
                audio_path: Some(wav.to_string_lossy().into_owned()),
                ..Default::default()
            })
            .inspect_err(|_| {
                // The PCM journal is still intact and will be recovered on startup.
                let _ = std::fs::remove_file(wav);
            })?;
        self.dictation
            .recorder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .acknowledge_recording()
            .unwrap_or_else(|err| warn!("Recording journal cleanup: {err}"));

        cancel.check()?;

        // 2. Claim exclusive Dictation slot on SpeechScheduler & stop live preview.
        // Enforces `a04-refused-stop-ends-preview` and `a04-refused-preview-no-fallback`.
        let claim_gates = ClaimGates {
            backup_in_progress: self.backup_gate.is_backup_active(),
            host_update_active: self.backup_gate.maintenance_active(),
            shutting_down: self.is_shutting_down(),
            recorder_busy: false,
        };
        // A meeting holds the slot for as long as it runs, so its dictations go straight to the
        // recognizer, which takes one request at a time.
        let in_meeting = self.meetings.engine.is_active();
        let (lease, mut preview_outcome) = if in_meeting {
            let stopped = self
                .dictation
                .preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stop_recording(active.job_id.as_str());
            (None, stopped)
        } else {
            let mut preview = self
                .dictation
                .preview
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match self.speech_scheduler.stop_recording_and_claim(
                active.job_id.as_str(),
                claim_gates,
                &mut preview,
            ) {
                StopRecordingOutcome::Claimed { lease, preview } => (Some(lease), preview),
                StopRecordingOutcome::RefusedBusy { reason, .. } => {
                    self.settle_dictation(finish)?;
                    self.publish_event(
                        AppEvent::RecordingCanceled {
                            job_id: active.job_id,
                        },
                        None,
                    );
                    return Err(ControllerError::Busy(reason.to_string()));
                }
            }
        };

        // 3. Transition Recording -> Transcribing
        self.transition_dictation(DictationState::Transcribing);
        self.emit_overlay(json!({"state":"Processing", "processingStage":"transcribing"}));

        let mut recovered = false;
        let plain =
            !active.command_mode && !active.route_by_voice && active.target_action_id.is_none();
        let retry_notice = |message: &str| {
            self.emit_ui_event("toast", json!({"message":message, "tone":"info"}));
        };
        if let Some(remote) = &active.remote {
            match remote.prepare_decode(&cancel, plain, retry_notice) {
                Ok(reconnected) => recovered = reconnected,
                Err(err) => {
                    drop(lease);
                    return self.fail_dictation(finish, err);
                }
            }
            cancel.check()?;
        }

        let decoding_started = Instant::now();
        let remote_mark = active
            .remote
            .as_ref()
            .map(|_| self.speech_router.remote_backend().timing_mark());
        let window_preview = native.is_none() && preview_outcome.owned_preview && !in_meeting;
        let streamed = native
            .filter(|_| preview_outcome.owned_preview && !in_meeting)
            .and_then(|preview| preview.finish_cancelable(&cancel))
            .and_then(|finished| {
                if !finished.text().is_empty() {
                    preview_outcome.text_so_far = finished.text().to_owned();
                }
                finished.into_transcript(
                    &self.speech_router.preview_backend()?,
                    &recording.samples_16k,
                    recording.dropped_samples,
                )
            });

        let (language, model_id, auto_paste_enabled, copy_to_clipboard, cleanup_level) = {
            let s = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lang = self.dictation_preferences(&s).current().to_owned();
            let model = self
                .speech_scheduler
                .runtime_info()
                .model_key
                .unwrap_or_else(|| {
                    core_settings_to_ui(&s, self.dictation_preferences(&s)).selected_model_id
                });
            (
                lang,
                model,
                s.paste.auto_paste,
                s.paste.copy_clipboard,
                s.ai.transcript_cleanup_level,
            )
        };

        cancel.check()?;
        let options = TranscribeOptions {
            language: Some(language.clone()),
            phrases: self.recognition_phrases(),
            cancel: cancel.clone(),
        };
        let early = active.incremental.take().filter(|_| {
            !in_meeting && recording.samples_16k.len() >= ow_engine::backend::MAX_WINDOW_SAMPLES
        });
        let saved = early.as_ref().and_then(|_| {
            recording
                .saved_pcm()
                .inspect_err(|err| warn!("Cannot verify early dictation against WAV: {err}"))
                .ok()
        });
        let verified = match (early, &saved) {
            (Some(session), Some((pcm, true))) => session.finish(pcm, &options),
            _ => None,
        };
        cancel.check()?;
        let raw_text = if let Some(text) = streamed.or(verified) {
            text
        } else {
            let pcm_f32 = match saved {
                Some((samples, _)) => ow_audio::dsp::pcm_i16_to_f32(&samples),
                None if self.speech_router.active_route()
                    == crate::speech_router::ActiveSpeechRoute::Local =>
                {
                    recording.file_pcm()
                }
                None => ow_audio::dsp::pcm_i16_to_f32(&recording.samples_16k),
            };

            if audible(&pcm_f32) {
                let job = SpeechJob {
                    lane: SpeechLane::Dictation,
                    pcm_16k: pcm_f32,
                    options: options.clone(),
                    coalesce_key: None,
                    progress_cb: Some(self.split_overlay(&cancel)),
                };
                let heard = if in_meeting {
                    self.speech_router.transcribe(
                        &job.pcm_16k,
                        &job.options,
                        job.progress_cb.clone(),
                    )
                } else {
                    self.speech_scheduler.submit(job).wait()
                };
                let heard = heard.or_else(|err| {
                    let Some(remote) = active.remote.as_ref().filter(|_| plain) else {
                        return Err(err);
                    };
                    remote
                        .recover_refused_dictation(
                            err,
                            &options,
                            || ow_audio::dsp::pcm_i16_to_f32(&recording.samples_16k),
                            retry_notice,
                        )
                        .inspect(|_| recovered = true)
                });
                match heard {
                    Ok(transcript) => transcript.text.trim().to_owned(),
                    Err(err) => {
                        drop(lease);
                        return self.fail_dictation(finish, err);
                    }
                }
            } else {
                String::new()
            }
        };

        let transcription_ms = decoding_started.elapsed().as_millis() as u64;
        let remote_timing =
            remote_mark.map(|mark| self.speech_router.remote_backend().timing_since(mark));
        if raw_text.is_empty()
            && window_preview
            && let Some(lease) = &lease
        {
            let mut options = self
                .dictation
                .preview_options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            options.cancel = lease.cancel_token().linked(&finish.speech);
            if let Some(text) = self.speech_scheduler.finish_empty_preview(
                &self.dictation.preview,
                active.job_id.as_str(),
                &options,
            ) {
                preview_outcome.text_so_far = text;
            }
        }
        if let Some(lease) = lease {
            lease.settle();
            lease.release();
        }

        cancel.check()?;
        if raw_text.is_empty() {
            self.diagnostics
                .record(&[("stop_to_result_s", processing_at.elapsed().as_secs_f64())]);
            self.settle_dictation(finish)?;
            // Enforce `a04-refused-preview-no-fallback`: ONLY fall back to preview text when this
            // recording actually owned its live preview session!
            let fallback_preview = preview_outcome
                .owned_preview
                .then_some(preview_outcome.text_so_far.trim())
                .filter(|t| !t.is_empty());
            self.publish_event(
                AppEvent::TranscriptionFailed {
                    job_id: active.job_id.clone(),
                    error: ow_core::events::TranscriptionFailureKind::NoSpeech,
                    message: None,
                },
                None,
            );
            if let Some(text) = fallback_preview {
                // Deliberately separate from live revisions and saved results.
                self.event_emitter
                    .emit("dictation:unsaved-preview", json!({ "text": text }));
            }
            let notice = if fallback_preview.is_some() {
                "No speech detected — showing the live preview (not saved)"
            } else {
                "No speech detected"
            };
            self.emit_overlay(json!({"state":"MomentNotice", "noticeText":notice}));
            self.delete_history_entry(&pending.id)?;

            return Ok(StopDictationResponse {
                state: DictationState::Idle,
                entry: None,
            });
        }

        // 3b. The user's before-cleanup filters, then Route by voice, then filters that programs
        // leased. Leased ones cannot steer where words go, or see words for an action that takes
        // none from programs.
        let prefs = self.core_settings_snapshot().paste;
        if !prefs.app_context_enabled {
            active.focus = None;
        } else if let Some(snapshot) = read.and_then(|pending| pending.finish())
            && allows_nearby_text(&snapshot, &prefs)
            && let Some(focus) = active.focus.as_mut()
        {
            focus.caret_context = snapshot.caret_context;
        }
        cancel.check()?;
        let mut spoken = raw_text.clone();
        let mut program_words = false;
        let mut handled_by_filter = false;
        let mut target = active.target_action_id.as_ref().and_then(|id| {
            self.list_automation_actions()
                .into_iter()
                .find(|a| a.id == *id && a.enabled)
        });
        if active.target_action_id.is_some() && target.is_none() {
            self.settle_dictation(finish)?;
            self.delete_history_entry(&pending.id)?;
            self.emit_overlay_moment("MomentCanceled", Some("That action is unavailable."), None);
            return Ok(StopDictationResponse {
                state: DictationState::Idle,
                entry: None,
            });
        }
        if !active.command_mode {
            let mut before = FilterStageRun::new(FilterStage::BeforeCleanup);
            let context = self.filter_context(&active, target.as_ref(), &language);
            match self.filter_words(
                &mut before,
                &spoken,
                context,
                FilterSet::Saved,
                &finish.cleanup,
            ) {
                Filtered::Words { text, .. } => spoken = text,
                Filtered::Handled => handled_by_filter = true,
            }
            cancel.check()?;
            let ask_on_name =
                active.ask_on_action_name && self.desktop_consent_gate.allow_auto_routing();
            if (active.route_by_voice || ask_on_name) && !handled_by_filter {
                // Words that no action claims are pasted as a normal dictation.
                let routed = self.resolve_routed_action(&active.job_id, &spoken, ask_on_name);
                cancel.check()?;
                match routed {
                    RoutedDictation::Action(item, payload) => {
                        target = Some(*item);
                        if !payload.trim().is_empty() {
                            spoken = payload;
                        }
                    }
                    RoutedDictation::Paste => {}
                    RoutedDictation::Canceled => {
                        self.settle_dictation(finish)?;
                        self.emit_overlay_moment("MomentCanceled", Some("Action canceled."), None);
                        self.delete_history_entry(&pending.id)?;
                        return Ok(StopDictationResponse {
                            state: DictationState::Idle,
                            entry: None,
                        });
                    }
                    RoutedDictation::Unavailable(message) => {
                        self.emit_ui_event("toast", json!({"message": message, "tone": "warning"}));
                    }
                }
            }
            let leased_allowed = target
                .as_ref()
                .is_none_or(|item| self.takes_program_words(item));
            if leased_allowed && !handled_by_filter {
                let context = self.filter_context(&active, target.as_ref(), &language);
                match self.filter_words(
                    &mut before,
                    &spoken,
                    context,
                    FilterSet::Leased,
                    &finish.cleanup,
                ) {
                    Filtered::Words { text, by_program } => {
                        spoken = text;
                        program_words = by_program;
                    }
                    Filtered::Handled => handled_by_filter = true,
                }
            }
        }

        cancel.check()?;
        // Route first so a spoken alias gets the same preparation as the action shortcut.
        use ow_automation::actions::ActionShaping;
        let action = target.as_ref().map(AutomationActionItem::to_action);
        let shaping = action.as_ref().map(|a| &a.shaping);
        // A default can be switched off while recording or transcribing.
        // Never turn a plain recording into a cleanup request retroactively.
        let cleanup_enabled = self.standard_cleanup_enabled();
        active.profile = active
            .profile
            .take()
            .filter(|profile| profile.enabled(cleanup_enabled));
        let named = match shaping {
            Some(ActionShaping::Profile(id)) => {
                find_cleanup_profile(&self.core_settings_snapshot(), id)
            }
            _ => None,
        };
        let profile = named
            .as_ref()
            .or_else(|| active.profile.as_ref().and_then(RecordingProfile::named));
        let cleanup_enabled = !handled_by_filter
            && match shaping {
                Some(ActionShaping::Raw) => false,
                Some(ActionShaping::Profile(_)) => profile.is_some(),
                None if !active.command_mode
                    && !active.route_by_voice
                    && active.target_action_id.is_none() =>
                {
                    active.profile.is_some()
                }
                _ => cleanup_enabled || profile.is_some(),
            };
        // Explicit selection sharing is independent from nearby text. Keep the selection
        // out of cleanup prompts and request it only after the destination is known.
        let selected = active
            .focus
            .as_ref()
            .filter(|_| {
                !handled_by_filter
                    && active.source.is_user_started()
                    && prefs.app_context_enabled
                    && action.as_ref().is_some_and(|a| {
                        a.kind == ow_automation::actions::ActionKind::InstalledAgent
                            && a.param_bool("include_selection")
                    })
            })
            .and_then(|focus| {
                self.dictation
                    .context
                    .request(Arc::clone(&self.focus_context), focus, &prefs, true)
            });

        // 4. Transition Transcribing -> CleaningUp: Command Mode or dictionary/snippets + AI cleanup
        self.transition_dictation(DictationState::CleaningUp);
        let mut rich_delivery = None;
        let mut before_ai = None;
        let mut cleanup_ms = None;
        let mut cleanup_info = None;
        let mut personalization = ai_snippets::PersonalizationUsage::default();
        let (final_text, was_cleaned) = if active.command_mode {
            self.emit_overlay(json!({"state":"CleaningUp", "cleaningLabel":"Rewriting..."}));
            let rewrite = self.run_command_mode_rewrite(&raw_text, finish.cleanup.clone());
            cancel.check()?;
            match rewrite {
                Ok(rewritten) => (rewritten, true),
                Err(reason) => {
                    self.settle_dictation(finish)?;
                    // `A04-48/49`: on Command Mode refusal/error, abort and discard instruction
                    // audio WITHOUT falling back to auto-paste or saving instruction to history.
                    warn!("Command Mode rewrite refused/failed: {reason}");
                    {
                        let mut recorder = self
                            .dictation
                            .recorder
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let _ = recorder.discard_journal();
                    }
                    if let Some(ref wav) = recording.wav_path {
                        let _ = std::fs::remove_file(wav);
                    }
                    let _ = self.delete_history_entry(&pending.id);
                    self.emit_ui_event(
                        "toast",
                        json!({
                            "message": reason,
                            "tone": "warning",
                        }),
                    );
                    self.emit_overlay_moment("Error", None, Some(&reason));
                    return Ok(StopDictationResponse {
                        state: DictationState::Idle,
                        entry: None,
                    });
                }
            }
        } else if handled_by_filter {
            (spoken.clone(), false)
        } else {
            let prepared = self.prepare_personalized_text(
                &spoken,
                Some(LiveSnippets {
                    focus: active.focus.as_ref(),
                    personal_dictation: active.source.is_user_started()
                        && active.target_action_id.is_none()
                        && !active.route_by_voice
                        && target.is_none()
                        && !program_words
                        && spoken == raw_text,
                }),
            )?;
            personalization = prepared.usage;
            cancel.check()?;
            let cleaned = if cleanup_enabled {
                let started = Instant::now();
                let cleaned = self.try_ai_transcript_cleanup(
                    &prepared,
                    cleanup_level,
                    active.focus.as_ref(),
                    profile,
                    CleanupJob::Dictation(finish.cleanup.clone()),
                );
                cleanup_ms = Some(started.elapsed().as_millis() as u64);
                cleaned
            } else {
                None
            };
            let (cleaned, info) = cleaned.unzip();
            cleanup_info = info;
            let by_ai = cleaned.is_some();
            let local = prepared.local();
            if cleaned.as_ref().is_some_and(|res| res.plain != local.plain) {
                before_ai = Some(local.plain.clone());
            }
            let output = cleaned.unwrap_or(local);
            if !output.html.is_empty() {
                rich_delivery = Some((output.plain.clone(), output.html));
            }
            let changed = by_ai || output.plain != spoken;
            (output.plain, changed)
        };

        cancel.check()?;
        // 4b. The user's after-cleanup filters, then the action the words are for, if any.
        let mut final_text = final_text;
        if !handled_by_filter && let Some(ActionShaping::Transform(id)) = shaping {
            self.emit_overlay(json!({"state":"CleaningUp", "cleaningLabel":"Rewriting..."}));
            let transformed = self.transform_cancelable(id, &final_text, finish.cleanup.clone());
            cancel.check()?;
            match transformed {
                Ok(text) if !text.trim().is_empty() => {
                    before_ai.get_or_insert_with(|| final_text.clone());
                    final_text = text;
                }
                _ => self.emit_ui_event("toast", json!({"message":"The transform was unavailable. Review the original words before sending.", "tone":"warning"})),
            }
        }
        if !active.command_mode && !handled_by_filter {
            let leased_too = target
                .as_ref()
                .is_none_or(|item| self.takes_program_words(item));
            let set = if leased_too {
                FilterSet::All
            } else {
                FilterSet::Saved
            };
            let context = self.filter_context(&active, target.as_ref(), &language);
            let mut after = FilterStageRun::new(FilterStage::AfterCleanup);
            match self.filter_words(&mut after, &final_text, context, set, &finish.cleanup) {
                Filtered::Words { text, by_program } => {
                    final_text = text;
                    program_words |= by_program;
                }
                Filtered::Handled => handled_by_filter = true,
            }
        }
        let result_at = Instant::now();
        self.diagnostics.record(&[(
            "stop_to_result_s",
            (result_at - processing_at).as_secs_f64(),
        )]);
        finish.speech.token().check()?;
        let mut delivered_by_action = false;
        let action_target = action.as_ref().map(|a| a.name.clone());
        // A post-cleanup filter may have changed the text. Never paste or copy stale HTML.
        let html = rich_delivery
            .as_ref()
            .filter(|(plain, _)| plain == &final_text)
            .map(|(_, html)| html.as_str());
        let app_category = active.focus.as_ref().and_then(|f| self.usage_category(f));
        if !handled_by_filter && let Some(action) = action {
            let action_name = action.name.clone();
            let act_ctx = ow_automation::actions::runtime::ActionExecutionContext {
                job_id: active.job_id.clone(),
                source: active.source,
                text: final_text.clone(),
                raw_text: before_ai.clone(),
                language: language.clone(),
                html: html.map(str::to_owned),
                selection: selected
                    .and_then(|p| p.finish())
                    .and_then(|s| s.selected_text),
                app: active
                    .focus
                    .as_ref()
                    .filter(|f| {
                        !f.app_id.is_empty() && !ow_platform::context_capture::excluded(f, &prefs)
                    })
                    .map(|f| EventAppInfo {
                        id: f.app_id.clone(),
                        name: f.app_name.clone(),
                        category: app_category.clone().unwrap_or_default(),
                    }),
                program_words,
            };
            let settings_snap = self.core_settings_snapshot();
            let runtime = Arc::clone(&self.action_runtime);
            let sink = self.reply_sink(active.paste_target.clone());
            let run = finish.action.clone();
            let outcome = run_future_sync(async move {
                runtime
                    .execute_controlled(&action, &act_ctx, &settings_snap, Some(&sink), &run)
                    .await
            });
            self.settle_dictation(finish)?;
            if let Some(outcome) = outcome {
                if outcome.stopped {
                    self.emit_overlay_moment("MomentCanceled", Some("Action canceled."), None);
                    self.delete_history_entry(&pending.id)?;
                    return Ok(StopDictationResponse {
                        state: DictationState::Idle,
                        entry: None,
                    });
                }
                let message = if outcome.copied_fallback {
                    format!("{} — copied instead", outcome.message)
                } else if outcome.message.is_empty() {
                    format!("Ran action \"{action_name}\".")
                } else {
                    outcome.message
                };
                self.emit_overlay_moment("MomentNotice", Some(&message), None);
                self.emit_ui_event(
                    "toast",
                    json!({
                        "message": message,
                        "tone": if outcome.ok { "success" } else { "warning" },
                    }),
                );
            }
            // A failed runtime must never fall through to pasting the action's input.
            delivered_by_action = true;
        } else {
            self.settle_dictation(finish)?;
        }

        // The recording already has a recoverable row. Dispatch before the
        // final database writes and save the text even if delivery fails.
        self.transition_dictation(DictationState::Pasting);
        let delivery = if handled_by_filter {
            self.emit_overlay_moment("MomentNotice", Some(FILTER_HANDLED_MESSAGE), None);
            Ok(())
        } else if delivered_by_action {
            Ok(())
        } else if recovered {
            self.emit_overlay_moment(
                "MomentNotice",
                Some("Transcript recovered. Ready to copy."),
                None,
            );
            Ok(())
        } else if self.event_emitter.insert_into_scratchpad(&final_text) {
            self.confirm_delivery(&final_text);
            self.emit_overlay_moment("MomentNotice", Some("Added to Scratchpad"), None);
            Ok(())
        } else if auto_paste_enabled {
            self.paste_dictation(
                &mut active,
                &final_text,
                html,
                before_ai,
                finish.requested_at,
                result_at,
            )
            .map(|pasted| {
                if pasted {
                    self.play_cue(Cue::Landed);
                    self.dismiss_dictation_overlay(finish);
                }
            })
        } else if copy_to_clipboard {
            let result = self
                .dictation
                .auto_paste
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clipboard()
                .port()
                .write_rich_text(&final_text, html, None)
                .map_err(ControllerError::Delivery);
            if result.is_ok() {
                self.confirm_delivery(&final_text);
                self.emit_overlay_moment("MomentCopied", Some("Copied!"), None);
            }
            result
        } else {
            Ok(())
        };

        // 5. Commit the result and update usage.
        let duration_ms = if recording.duration_secs > 0.0 {
            (recording.duration_secs * 1000.0).round() as i64
        } else {
            (Utc::now() - active.started_at).num_milliseconds().max(0)
        };
        let app_name = active
            .focus
            .as_ref()
            .map(|f| f.app_name.clone())
            .filter(|s| !s.is_empty());
        let window_title = active
            .focus
            .as_ref()
            .map(|f| f.window_title.clone())
            .filter(|s| !s.is_empty());

        let source_name = match (&action_target, &active.profile) {
            _ if active.command_mode => "Command Mode".to_owned(),
            (Some(name), _) => format!("Action · {name}"),
            (_, Some(RecordingProfile::Named(p))) => format!("Quick Record · {}", p.name),
            _ => "Quick Record".to_owned(),
        };
        let file_size_bytes = wav.metadata().ok().map(|metadata| metadata.len());
        let saved = self.history_repo.update(
            &pending.id,
            HistoryUpdate {
                metadata_json: Some(Some(json!({ "source_name": source_name }).to_string())),
                transcription_details: Some(ow_db::history::TranscriptionDetails {
                    seconds: transcription_ms as f64 / 1000.0,
                    file_size: file_size_bytes,
                    cleanup: cleanup_info,
                }),
                raw_text: Some(raw_text.clone()),
                cleaned_text: Some(
                    (was_cleaned || cleanup_enabled || final_text != raw_text)
                        .then(|| final_text.clone()),
                ),
                source: Some(
                    if active.command_mode {
                        "command"
                    } else if action_target.is_some() {
                        "action"
                    } else {
                        "dictation"
                    }
                    .to_owned(),
                ),
                duration_ms: Some(Some(duration_ms)),
                engine: Some(Some(self.speech_scheduler.runtime_info().backend_id)),
                model: Some(Some(model_id)),
                language: Some(Some(language.clone())),
                app_name: Some(app_name),
                window_title: Some(window_title),
                ..Default::default()
            },
        )?;

        self.dictation.recent.saved(&saved);
        let mut stat_input = StatRecordInput::from_history_entry(&saved);
        stat_input.snippets_used = personalization.snippets;
        stat_input.snippet_words = personalization.snippet_words;
        stat_input.corrections = personalization.corrections;
        if let Some(name) = action_target {
            stat_input.entry_kind = "action".into();
            stat_input.target = Some(name);
        }
        if stat_input.entry_kind != "dictation" {
            stat_input.word_count = 0;
            stat_input.duration_ms = 0;
        }
        stat_input.app_category = app_category;
        if cleanup_enabled {
            stat_input.cleanup_level = Some(cleanup_level_str(cleanup_level).to_owned());
        }
        if let Err(err) = self.stats_repo.record(stat_input) {
            warn!("Cannot update usage statistics: {err}");
        }

        // 6. Publish replayable event tagged with history entry ID so delete can scrub it
        let completed_event = AppEvent::TranscriptionCompleted {
            job_id: active.job_id.clone(),
            mode: if target.is_some() {
                "action"
            } else {
                "dictation"
            }
            .to_owned(),
            routed: (active.route_by_voice || active.ask_on_action_name) && target.is_some(),
            action_id: target.map(|item| item.id),
            source: active.source,
            text: final_text.clone(),
            raw_text: Some(raw_text),
            language,
            app: active.focus.as_ref().map(|f| EventAppInfo {
                id: f.app_id.clone(),
                name: f.app_name.clone(),
                category: format!("{:?}", f.category).to_ascii_lowercase(),
            }),
            cleanup: cleanup_enabled.then(|| EventCleanupInfo {
                provider: self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .ai
                    .transcript_cleanup_provider
                    .clone(),
                model: self
                    .settings
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .ai
                    .transcript_cleanup_model
                    .clone(),
                level: cleanup_level_str(cleanup_level).to_owned(),
            }),
            audio_s: Some(recording.duration_secs),
        };
        self.publish_event(completed_event, Some(vec![saved.id.clone()]));
        self.publish_event(
            AppEvent::HistorySaved {
                job_id: active.job_id,
                record_id: saved.id.clone(),
                kind: "transcription".to_owned(),
            },
            Some(vec![saved.id.clone()]),
        );

        let mut ui_entry = self.history_to_ui(saved);
        let millis = |seconds: f64| (seconds * 1000.0).round() as u64;
        ui_entry.dictation_stats = Some(UiDictationStats {
            profile: active.profile.as_ref().map(UiRecordingProfile::from),
            transcription_ms,
            cleanup_ms,
            file_size_bytes,
            remote_host: remote_timing.as_ref().map(|t| t.host.clone()),
            network_ms: remote_timing.as_ref().and_then(|t| t.network_s).map(millis),
            host_ms: remote_timing.as_ref().and_then(|t| t.host_s).map(millis),
            requests: remote_timing.as_ref().map_or(0, |t| t.requests),
        });
        let entry_val = serde_json::to_value(&ui_entry).unwrap_or(Value::Null);
        self.event_emitter
            .emit("openwhisper://history-added", entry_val);
        self.event_emitter.emit(
            "history:changed",
            json!({ "action": "created", "entryId": ui_entry.id }),
        );

        delivery?;
        Ok(StopDictationResponse {
            state: DictationState::Idle,
            entry: Some(ui_entry),
        })
    }

    pub fn cancel_dictation(&self) -> ControllerResult<DictationState> {
        self.hotkey_runtime.notify_recording_ended();
        self.cancel_capture()
    }

    /// Say what the recording just did, if the user wants to hear it. Silent during a meeting,
    /// which records this computer's sound.
    fn play_cue(&self, cue: Cue) {
        let enabled = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .audio
            .recording_sounds;
        if enabled && !self.meetings.engine.is_active() {
            self.cues.play(cue);
        }
    }

    fn confirm_delivery(&self, text: &str) {
        if !text.trim().is_empty() {
            self.play_cue(Cue::Landed);
        }
    }

    // Close at successful paste, before the history write. All other paths
    // still dismiss once at teardown without interrupting a new recording.
    fn dismiss_dictation_overlay(&self, finish: &FinishingDictation) {
        finish
            .overlay_dismissed
            .call_once(|| self.emit_overlay(json!({"state":"Hidden"})));
    }

    // The hold state machine already owns its lock when a short press is discarded.
    pub(crate) fn cancel_capture(&self) -> ControllerResult<DictationState> {
        let started = Instant::now();
        let active = {
            let mut slot = self
                .dictation
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(finish) = &slot.finishing {
                if !finish.speech.is_canceled() && finish.action.cancel() {
                    let finish = finish.clone();
                    let _ = finish.cancel_started.set(started);
                    finish.speech.cancel();
                    finish.cleanup.cancel();
                    if let Some(capture) = &finish.post_roll {
                        capture.cancel();
                    }
                    drop(slot);
                    self.announce_dictation_cancel(&finish);
                }
                return Ok(self.get_dictation_state());
            }
            let Some(active) = slot.recording.take() else {
                return Ok(self.get_dictation_state());
            };
            active
        };
        self.emit_overlay_moment("MomentCanceled", None, None);
        self.play_cue(Cue::Cancel);
        *self
            .dictation
            .recording_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        {
            let mut recorder = self
                .dictation
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = recorder.cancel();
        }
        drop(active.private_mic);

        self.dictation
            .preview
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_recording(active.job_id.as_str());
        self.speech_scheduler
            .cancel_lane(SpeechLane::StreamingPreview);
        self.publish_event(
            AppEvent::RecordingCanceled {
                job_id: active.job_id,
            },
            None,
        );

        drop(active.remote);
        self.emit_overlay(json!({"state":"Hidden"}));
        self.finish_dictation_idle();
        self.diagnostics
            .record(&[("cancel_s", started.elapsed().as_secs_f64())]);
        Ok(DictationState::Idle)
    }

    pub(super) fn emit_overlay_moment(
        &self,
        state: &str,
        notice_text: Option<&str>,
        error_message: Option<&str>,
    ) {
        let mut payload = json!({"state":state});
        if let Some(obj) = payload.as_object_mut() {
            if let Some(notice) = notice_text {
                obj.insert("noticeText".to_owned(), json!(notice));
            }
            if let Some(err) = error_message {
                obj.insert("errorMessage".to_owned(), json!(err));
            }
        }
        self.emit_overlay(payload);
    }

    /// Ask the Fast judgments model which enabled action the words are for.
    fn filter_context(
        &self,
        active: &ActiveDictation,
        target: Option<&AutomationActionItem>,
        language: &str,
    ) -> FilterContext {
        FilterContext {
            job_id: active.job_id.as_str().to_owned(),
            mode: if target.is_some() {
                "action"
            } else {
                "dictation"
            }
            .to_owned(),
            action_id: target.map(|item| item.id.clone()),
            language: Some(language.to_owned()),
            app: active.focus.as_ref().map(|f| EventAppInfo {
                id: f.app_id.clone(),
                name: f.app_name.clone(),
                category: format!("{:?}", f.category).to_ascii_lowercase(),
            }),
        }
    }

    fn takes_program_words(&self, item: &AutomationActionItem) -> bool {
        ow_automation::actions::runtime::program_words_allowed(
            &item.to_action(),
            &self.core_settings_snapshot(),
        )
    }

    fn resolve_routed_action(
        &self,
        job_id: &JobId,
        spoken: &str,
        ask_on_name: bool,
    ) -> RoutedDictation {
        use ow_automation::actions::routing::{
            ROUTE_TIMEOUT_SECS, RouteTrigger, RoutingFailure, TEXT_MODEL_ROUTE_TIMEOUT_SECS,
            VoiceRouter,
        };
        let items: Vec<AutomationActionItem> = self
            .list_automation_actions()
            .into_iter()
            .filter(|a| a.enabled)
            .collect();
        let actions: Vec<_> = items.iter().map(AutomationActionItem::to_action).collect();
        let trigger = if ask_on_name {
            // Keep unmatched speech out of the judge and credential store.
            if ow_automation::actions::routing::gate(spoken, &actions, RouteTrigger::Auto)
                .is_empty()
            {
                return RoutedDictation::Paste;
            }
            RouteTrigger::Auto
        } else {
            RouteTrigger::Hotkey
        };
        if items.is_empty() {
            return RoutedDictation::Unavailable(
                "Route by voice has no actions turned on. Your words were pasted.".to_owned(),
            );
        }
        let core = self.core_settings_snapshot();
        if !core.automation.voice_routing_enabled {
            return RoutedDictation::Unavailable(
                "Route by voice is off. Turn it on in Settings > Actions. Your words were pasted."
                    .to_owned(),
            );
        }
        let route = ow_ai::judge::route_from_settings(&core);
        let injected = self
            .voice_route_judge
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(judge) = injected.or_else(|| self.build_fast_judge(&core)) else {
            return RoutedDictation::Unavailable(
                "Set up Fast judgments to use Route by voice. Your words were pasted.".to_owned(),
            );
        };
        let timeout = if route.profile.is_some() {
            TEXT_MODEL_ROUTE_TIMEOUT_SECS
        } else {
            ROUTE_TIMEOUT_SECS
        };
        let router = VoiceRouter::new(
            Arc::new(FastVoiceRouteJudge::new(judge, route.name)),
            self.desktop_consent_gate.clone(),
            self.event_bus.clone(),
        )
        .with_timeout(Duration::from_secs_f64(timeout));
        let (job_id, spoken) = (job_id.clone(), spoken.to_owned());
        let decision =
            run_future_sync(
                async move { router.decide(&job_id, &spoken, trigger, &actions).await },
            )
            .flatten();
        let Some(decision) = decision else {
            return RoutedDictation::Paste;
        };
        match decision.failure {
            Some(RoutingFailure::Timeout | RoutingFailure::Unreachable) => {
                return RoutedDictation::Unavailable(
                    "Route by voice couldn't choose an action. Your words were pasted.".to_owned(),
                );
            }
            Some(RoutingFailure::ConsentDeclined) => return RoutedDictation::Canceled,
            None => {}
        }
        decision
            .action_id
            .and_then(|id| items.into_iter().find(|a| a.id == id))
            .map_or(RoutedDictation::Paste, |item| {
                RoutedDictation::Action(Box::new(item), decision.payload)
            })
    }

    /// Build the judge chosen in Settings > Fast judgments (cloud or local).
    pub(crate) fn build_fast_judge(&self, settings: &AppSettings) -> Option<Arc<dyn FastJudge>> {
        build_fast_judge_from(
            self.llm_client.as_ref(),
            self.credential_store.as_ref(),
            &self.remote_ai,
            settings,
        )
    }

    fn transition_dictation(&self, next: DictationState) {
        let mut sm = self
            .dictation
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = sm.transition(next);
        drop(sm);
        self.emit_dictation_state(next);
    }

    fn finish_dictation_idle(&self) {
        {
            let mut sm = self
                .dictation
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sm.cancel();
        }
        {
            let mut activity = self
                .activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            activity.update(|snap| {
                snap.recording = false;
                snap.transcribing = false;
            });
        }
        self.emit_dictation_state(DictationState::Idle);
    }

    fn emit_dictation_state(&self, state: DictationState) {
        self.meetings
            .engine
            .set_dictating(state != DictationState::Idle);
        let state_val = serde_json::to_value(state).unwrap_or(Value::Null);
        let mut payload = json!({ "state": state_val });
        if state == DictationState::Recording {
            payload["profile"] = json!(self.recording_profile());
        }
        self.event_emitter.emit("dictation:state", payload);
    }

    /// Split notifications change the stage. Position reports only update an active decode.
    fn split_overlay(
        &self,
        cancel: &ow_engine::CancellationToken,
    ) -> ow_engine::backend::ProgressCallback {
        let look = overlay_look(
            &self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .to_owned();
        let emitter = Arc::clone(&self.event_emitter);
        let settings = Arc::clone(&self.settings);
        let cancel = cancel.clone();
        Arc::new(move |update| {
            // A late report must not replace the canceled notice.
            if cancel.is_canceled() {
                return;
            }
            if let Some(mut payload) = split_overlay_state(&update) {
                payload["look"] = json!(look);
                emitter.emit("overlay:state", payload);
            } else if update.transcribing
                && let Some(fraction) = update.fraction.filter(|n| n.is_finite() && *n > 0.0)
                && settings::show_transcription_progress(&settings)
            {
                // Like Python, reserve the last 4% for finalizing the transcript.
                let percent = (fraction.min(1.0) * 96.0) as u8;
                emitter.emit("dictation:progress", json!({"percent":percent}));
            }
        })
    }

    /// Project only the overlay setting. A recording-stage change shouldn't
    /// rebuild all Settings or query the paired host for language options.
    pub(crate) fn emit_overlay(&self, mut payload: Value) {
        let look = {
            let settings = self
                .settings
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            overlay_look(&settings).to_owned()
        };
        payload["look"] = json!(look);
        self.event_emitter.emit("overlay:state", payload);
    }
}

/// The overlay for the start and the end of splitting.
fn split_overlay_state(update: &ow_engine::backend::ProgressUpdate) -> Option<Value> {
    let split = update.split?;
    match split.chunks {
        None => Some(json!({"state":"MomentLargeFileSplit", "largeFileSizeMb":split.size_mb})),
        Some(_) if update.fraction == Some(0.0) => {
            Some(json!({"state":"Processing", "processingStage":"transcribing"}))
        }
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_engine::backend::{ProgressUpdate, SplitProgress};

    #[test]
    fn only_a_take_that_is_split_shows_the_large_file_stage() {
        let report = |split, fraction| ProgressUpdate {
            message: String::new(),
            fraction: Some(fraction),
            transcribing: true,
            split,
        };
        let split = |chunks| {
            Some(SplitProgress {
                size_mb: 48.5,
                chunks,
            })
        };
        assert!(split_overlay_state(&report(None, 0.0)).is_none());
        let splitting = split_overlay_state(&report(split(None), 0.0)).unwrap();
        assert_eq!(splitting["state"], "MomentLargeFileSplit");
        assert_eq!(splitting["largeFileSizeMb"], 48.5);
        let decoding = split_overlay_state(&report(split(Some(3)), 0.0)).unwrap();
        assert_eq!(decoding["processingStage"], "transcribing");
        // Finished chunks must not restart the animation.
        assert!(split_overlay_state(&report(split(Some(3)), 0.5)).is_none());
    }
}
