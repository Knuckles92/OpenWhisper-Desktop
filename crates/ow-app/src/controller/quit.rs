//! Review interruptible work and reserve a user-requested shutdown.

use super::AppController;
use crate::consent::ConsentRequestPayload;
use ow_core::state::QuitReview;
use std::sync::atomic::Ordering;

const WORK_CHANGED: &str = "Work changed while you were deciding. Choose Quit again to review it.";

impl AppController {
    pub fn set_walkthrough_review_dirty(&self, dirty: bool) {
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|activity| activity.unsaved_walkthrough = dirty);
    }

    pub(super) fn quit_review(&self) -> QuitReview {
        let uploads = self
            .upload_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(job, _)| matches!(job.status.as_str(), "queued" | "transcribing"))
            .map(|(job, _)| job.id.clone())
            .collect();
        let walkthrough = self
            .walkthroughs
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|item| item.recorder.is_some())
            .map(|item| item.detail.id.clone());
        let components = self.model_jobs.active_revision();
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .quit_review(uploads, walkthrough, components)
    }

    /// Ask at most once. Ignore repeated shortcuts while a decision is pending.
    /// The caller may shut down and exit only after receiving true.
    pub async fn reserve_user_quit(&self) -> Result<bool, String> {
        let Ok(_request) = self.quit_request.try_lock() else {
            return Ok(false);
        };
        if self.is_shutting_down() {
            return Ok(false);
        }
        if self
            .walkthrough_writing()
            .is_some_and(|job| job.section.is_some())
        {
            return Err("A Walkthrough is being transcribed. Stop transcription to keep the draft, then quit.".into());
        }
        let before = self.quit_review();
        if !before.reasons.is_empty() {
            let approved = self
                .desktop_consent_gate
                .prompt(ConsentRequestPayload {
                    request_id: String::new(),
                    kind: "quit_busy".into(),
                    title: "Quit RustyWhisper?".into(),
                    destination: before.reasons.join(", "),
                    detail: match (before.unsaved_walkthrough, before.reasons.len()) {
                        (true, 1) => "Quitting now will discard your unsaved Walkthrough edits.",
                        (true, _) => "Quitting now will stop this work and discard your unsaved Walkthrough edits.",
                        _ => "Quitting now will stop this work before it finishes.",
                    }.into(),
                    allow_label: "Quit anyway".into(),
                    deny_label: "Keep working".into(),
                })
                .await?;
            if !approved {
                return Ok(false);
            }
        }

        // Match the startup order in prepare_desktop_update. Do not hold these
        // locks during approval, shutdown, or an await. Starts recheck shutdown
        // after acquiring the same lock.
        let _runtime = self.runtime_change.try_lock().map_err(|_| {
            "RustyWhisper is changing the speech engine or starting work. Try quitting again shortly."
        })?;
        let _meeting = self
            .meetings
            .speech
            .starting
            .try_lock()
            .map_err(|_| "A meeting is starting. Try quitting again shortly.")?;
        // Finishing a guide takes its recorder before transcribing the audio.
        // Keep that interval protected until the document is saved and any
        // automatic write-up has registered its own interruptible work.
        let _guide =
            self.walkthroughs.publish.try_lock().map_err(
                |_| "A Walkthrough is being saved. Try quitting again once it finishes.",
            )?;
        let now = self.quit_review();
        self.scratchpad
            .flush(None)
            .map_err(|e| format!("Could not save Scratchpad. {e}"))?;
        if (!now.reasons.is_empty() && now != before)
            || !self.model_jobs.reserve_shutdown(before.component_revision)
        {
            return Err(WORK_CHANGED.into());
        }
        Ok(!self.root_cancel_flag.swap(true, Ordering::AcqRel))
    }
}
