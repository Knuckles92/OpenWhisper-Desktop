//! A single, independent AI write-up can run alongside dictation.

use std::sync::Mutex;

use ow_ai::error::CancelToken;
use ow_core::AppEvent;
use ow_walkthrough::write_up::WriteUpOperation;
use serde_json::json;

use super::{
    AppController, ControllerError, ControllerResult, UiWalkthroughDetail, WalkthroughWriting,
};

#[derive(Default)]
pub(super) struct Writer {
    active: Mutex<Option<(WriteUpOperation, CancelToken)>>,
    // Keep start, stop and clear notifications in order while allowing the
    // window bridge to read the latest snapshot synchronously during emit.
    changes: Mutex<()>,
}

pub(super) struct WriteUp<'a> {
    controller: &'a AppController,
    cancel: CancelToken,
}

impl Drop for WriteUp<'_> {
    fn drop(&mut self) {
        let writer = &self.controller.walkthroughs.writer;
        let _change = writer
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        writer
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.controller
            .activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .update(|work| work.write_up_running = false);
        self.controller
            .emit_ui_event("walkthrough:writing", serde_json::Value::Null);
    }
}

impl WriteUp<'_> {
    pub(super) fn report_section(&self, index: usize, total: usize, cleaning: bool) -> bool {
        let writer = &self.controller.walkthroughs.writer;
        let _change = writer
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = {
            let mut active = writer
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some((job, _)) = active.as_mut() else {
                return false;
            };
            if !job.section(index, total, cleaning) {
                return false;
            }
            job.state().clone()
        };
        self.controller
            .emit_ui_event("walkthrough:writing", json!(state));
        true
    }

    pub(super) fn run(
        &self,
        id: &str,
        style: String,
        custom_prompt: Option<String>,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        let app = self.controller;
        let result = app.write_walkthrough_version(id, style, custom_prompt, self.cancel.clone());
        // A cancellation that won the race with a provider error still reports
        // "canceled". A committed version has already closed this boundary.
        let result = app.finish_writeup_operation().and(result);
        if !app.is_shutting_down() {
            match &result {
                Ok(Some(_)) => self.completed(id, true, String::new()),
                Err(error) => self.completed(id, false, error.to_string()),
                Ok(None) => {}
            }
        }
        result
    }

    fn completed(&self, id: &str, ok: bool, error: String) {
        let (number, reference) = self.controller.walkthrough_number(id);
        self.controller.publish_event(
            AppEvent::WalkthroughWriteupCompleted {
                folder: id.to_owned(),
                number,
                reference,
                ok,
                // Keep the complete error on the local card. Python's automation
                // catalog exposes at most 200 characters to event subscribers.
                error: error.chars().take(200).collect(),
            },
            None,
        );
    }
}

impl AppController {
    #[must_use]
    pub fn walkthrough_writing(&self) -> Option<WalkthroughWriting> {
        self.walkthroughs
            .writer
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(job, _)| job.state().clone())
    }

    pub fn cancel_walkthrough_writeup(&self, id: &str, operation: &str) -> bool {
        let writer = &self.walkthroughs.writer;
        let _change = writer
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = {
            let mut active = writer
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some((job, cancel)) = active.as_mut() else {
                return false;
            };
            if !job.stop(id, operation) {
                return false;
            }
            if cancel.is_cancelled() {
                return true;
            }
            cancel.cancel();
            job.state().clone()
        };
        self.emit_ui_event("walkthrough:writing", json!(state));
        true
    }

    pub(super) fn begin_writeup(
        &self,
        id: &str,
        operation: String,
        automatic: bool,
    ) -> ControllerResult<WriteUp<'_>> {
        self.begin_walkthrough_job(id, operation, automatic, None)
    }

    pub(super) fn begin_walkthrough_job(
        &self,
        id: &str,
        operation: String,
        automatic: bool,
        sections: Option<usize>,
    ) -> ControllerResult<WriteUp<'_>> {
        let writer = &self.walkthroughs.writer;
        let _change = writer
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active = writer
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_shutting_down() {
            return Err(ControllerError::Busy(
                "RustyWhisper is shutting down.".into(),
            ));
        }
        if active.is_some() {
            return Err(ControllerError::Busy(
                "A walkthrough write-up is already running.".into(),
            ));
        }
        let mut job = WriteUpOperation::new(id.to_owned(), operation, automatic);
        if let Some(total) = sections {
            job.section(1, total, false);
        }
        let state = job.state().clone();
        let cancel = CancelToken::new();
        *active = Some((job, cancel.clone()));
        drop(active);
        self.activity_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            // Transcription still owns the publication lock. Quit must wait
            // for a saved draft, so only an AI write-up offers Quit anyway.
            .update(|work| work.write_up_running = sections.is_none());
        self.emit_ui_event("walkthrough:writing", json!(state));
        Ok(WriteUp {
            controller: self,
            cancel,
        })
    }

    pub(crate) fn finish_writeup_operation(&self) -> ControllerResult<()> {
        let mut active = self
            .walkthroughs
            .writer
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_shutting_down() || !active.as_mut().is_some_and(|(job, _)| job.finish()) {
            return Err(ControllerError::Busy("canceled".into()));
        }
        Ok(())
    }

    pub fn generate_walkthrough_writeup(
        &self,
        id: &str,
        style: String,
        custom_prompt: Option<String>,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        self.generate_walkthrough_writeup_with_operation(
            id,
            style,
            custom_prompt,
            uuid::Uuid::new_v4().to_string(),
        )
    }

    pub fn generate_walkthrough_writeup_with_operation(
        &self,
        id: &str,
        style: String,
        custom_prompt: Option<String>,
        operation: String,
    ) -> ControllerResult<Option<UiWalkthroughDetail>> {
        if operation.trim().is_empty()
            || operation.len() > 128
            || operation.chars().any(char::is_control)
        {
            return Err(ControllerError::InvalidInput(
                "Invalid write-up operation.".into(),
            ));
        }
        let job = {
            let _publish = self
                .walkthroughs
                .publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let guides = self
                .walkthroughs
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(guide) = guides.iter().find(|guide| guide.detail.id == id) else {
                return Ok(None);
            };
            guide.detail.require_editable()?;
            // Do not take the automatic writer's slot between recording and
            // delivery, including when a retry arrives via MCP.
            if guides
                .iter()
                .any(|guide| guide.recorder.is_some() && guide.writeup_style.is_some())
            {
                return Err(ControllerError::Busy(
                    "Finish the active walkthrough first.".into(),
                ));
            }
            drop(guides);
            self.begin_writeup(id, operation, false)?
        };
        job.run(id, style, custom_prompt)
    }
}
