//! Keep short instructions separate from normal dictation, History and paste.
use super::*;
use ow_audio::recorder::InstructionControl;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum RuleProgress {
    Listening {
        mic: String,
        level: f64,
        seconds: u64,
    },
    Transcribing,
}

#[derive(Clone, Default)]
pub(super) struct RuleTake {
    id: String,
    finish: Arc<AtomicBool>,
    cancel: CancellationSource,
}

struct RuleGuard<'a> {
    controller: &'a AppController,
    _activity: ActivityGuard,
}

impl Drop for RuleGuard<'_> {
    fn drop(&mut self) {
        let mut take = self
            .controller
            .dictation
            .rule_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.controller
            .activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|snap| snap.rule_dictation_busy = false);
        *take = None;
    }
}

impl AppController {
    pub(super) fn rule_dictation_busy(&self) -> bool {
        self.dictation
            .rule_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    pub(crate) fn check_rule_idle(&self) -> ControllerResult<()> {
        if self.rule_dictation_busy() {
            return Err(ControllerError::Busy(
                "Finish dictating the cleanup rule first.".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn discard_rule_take(&self) {
        if let Some(take) = self
            .dictation
            .rule_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            take.cancel.cancel();
        }
    }

    pub fn stop_cleanup_rule(&self, request_id: &str, discard: bool) -> bool {
        let active = self
            .dictation
            .rule_take
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(take) = active.as_ref().filter(|take| take.id == request_id) else {
            return false;
        };
        if discard {
            take.cancel.cancel();
        } else {
            take.finish.store(true, Ordering::Release);
        }
        true
    }

    pub fn dictate_cleanup_rule(
        &self,
        request_id: String,
        mut progress: impl FnMut(RuleProgress) -> bool,
    ) -> ControllerResult<Option<String>> {
        if request_id.trim().is_empty() {
            return Err(ControllerError::InvalidInput(
                "Missing rule recording ID.".into(),
            ));
        }
        let take = RuleTake {
            id: request_id,
            ..Default::default()
        };
        let _guard = {
            let _change = self
                .runtime_change
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _starting = self
                .meetings
                .speech
                .starting
                .try_lock()
                .map_err(|_| ControllerError::Busy("A meeting is starting.".into()))?;
            self.check_desktop_maintenance()?;
            if !self.core_settings_snapshot().ai.transcript_cleanup_enabled {
                return Err(ControllerError::Busy(
                    "Turn on AI cleanup to dictate a rule.".into(),
                ));
            }
            if self.meetings.engine.is_active() {
                return Err(ControllerError::Busy(
                    "End the meeting before dictating a rule.".into(),
                ));
            }
            if self.capture_active() {
                return Err(ControllerError::Busy(
                    "Finish recording or transcribing first.".into(),
                ));
            }
            let status = self.get_runtime_status();
            if !status.ready {
                return Err(ControllerError::Busy(status.message));
            }
            let activity = self
                .backup_gate
                .try_acquire_activity(GateActivity::Dictation)?;
            self.stop_mic_test();
            self.audio_player.stop();
            *self
                .dictation
                .rule_take
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(take.clone());
            self.activity_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .update(|snap| snap.rule_dictation_busy = true);
            RuleGuard {
                controller: self,
                _activity: activity,
            }
        };
        let mut config = RecorderConfig::new(self.paths.recorded_audio_file());
        config.device_priority = self.input_priority();
        let mut recorder = AudioRecorder::new(self.audio_backend.clone(), config);
        let result = recorder.record_instruction(|name, level, elapsed| {
            let listening = progress(RuleProgress::Listening {
                mic: name.into(),
                level,
                seconds: elapsed.as_secs(),
            });
            if !listening || take.cancel.is_canceled() || self.is_shutting_down() {
                InstructionControl::Discard
            } else if take.finish.load(Ordering::Acquire) {
                InstructionControl::Finish
            } else {
                InstructionControl::Listen
            }
        })?;
        let Some(recorded) = result else {
            return Ok(None);
        };
        if take.cancel.is_canceled() || !progress(RuleProgress::Transcribing) {
            return Ok(None);
        }
        let pcm = recorded.file_pcm();
        let empty = || {
            ControllerError::InvalidInput("No speech heard. Try dictating the rule again.".into())
        };
        if !audible(&pcm) {
            return Err(empty());
        }
        let heard = self
            .speech_scheduler
            .submit(SpeechJob {
                lane: SpeechLane::Dictation,
                pcm_16k: pcm,
                options: TranscribeOptions {
                    cancel: take.cancel.token(),
                    ..Default::default()
                },
                coalesce_key: None,
                progress_cb: None,
            })
            .wait();
        if take.cancel.is_canceled() {
            return Ok(None);
        }
        let text = heard?.text;
        if text.trim().is_empty() {
            return Err(empty());
        }
        Ok(Some(text.trim().to_owned()))
    }

    /// Never return a provider's error body, which could include the user's words.
    /// A missing suggestion tells the editor to offer the original for review.
    pub async fn polish_cleanup_rule(
        &self,
        instruction: &str,
        provider: &str,
        model: &str,
    ) -> ControllerResult<Option<String>> {
        let settings = self.core_settings_snapshot();
        if !settings.ai.transcript_cleanup_enabled {
            return Err(ControllerError::Busy(
                "Turn on AI cleanup to teach a rule.".into(),
            ));
        }
        self.personalization
            .repo
            .cleanup_rules()
            .check_instruction(instruction)?;
        if cleanup_is_an_agent(&settings)
            || settings.ai.transcript_cleanup_provider != provider
            || settings.ai.transcript_cleanup_model != model
        {
            return Ok(None);
        }
        let Some(cleaner) = self.cleanup_client_from(&settings) else {
            return Ok(None);
        };
        let reply = cleaner
            .polish_rule(instruction, &AiCancelToken::new())
            .await;
        Ok((reply.error.is_none() && !reply.text.trim().is_empty())
            .then(|| reply.text.trim().to_owned()))
    }
}
